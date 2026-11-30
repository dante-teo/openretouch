use rusqlite::{Connection, OptionalExtension, params, params_from_iter, types::Value};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Error, ErrorCode, Flag, Page, Photo, Project, Result, Sort,
    project::{PHOTO_COLUMNS, photo_in, row_photo, signature, validate_page},
};

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    #[default]
    Unreviewed,
    NeedsReview,
    Accepted,
    Rejected,
}

impl ReviewStatus {
    fn key(self) -> &'static str {
        match self {
            Self::Unreviewed => "unreviewed",
            Self::NeedsReview => "needs_review",
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CollectionMetadata {
    pub groups: Vec<String>,
    pub tags: Vec<String>,
    pub review: ReviewStatus,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct CollectionPhoto {
    pub photo: Photo,
    pub catalog: CollectionMetadata,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CollectionFilter {
    pub ids: Vec<String>,
    pub groups: Vec<String>,
    pub tags: Vec<String>,
    #[schemars(range(min = 0, max = 5))]
    pub min_rating: Option<u8>,
    #[schemars(range(min = 0, max = 5))]
    pub max_rating: Option<u8>,
    pub flags: Vec<Flag>,
    pub formats: Vec<String>,
    /// Inclusive source Exif DateTimeOriginal, written as YYYY:MM:DD HH:MM:SS.
    pub captured_from: Option<String>,
    /// Inclusive source Exif DateTimeOriginal, written as YYYY:MM:DD HH:MM:SS.
    pub captured_through: Option<String>,
    pub edited: Option<bool>,
    pub review: Vec<ReviewStatus>,
    pub operations: Vec<Uuid>,
    pub operation_types: Vec<String>,
    pub presets: Vec<Uuid>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CollectionSelection {
    pub include: CollectionFilter,
    pub exclude: Option<CollectionFilter>,
    pub sort: Sort,
    pub descending: bool,
}

fn valid_labels(labels: &[String]) -> bool {
    labels.len() <= 200
        && labels.iter().all(|label| {
            !label.trim().is_empty() && label.len() <= 128 && !label.chars().any(char::is_control)
        })
}

pub(crate) fn sort_order(sort: Sort, descending: bool) -> String {
    let field = match sort {
        Sort::Imported => "seq",
        Sort::Name => "name COLLATE NOCASE",
        Sort::Rating => "rating",
        Sort::CaptureTime => "coalesce(json_extract(source_json, '$.exif.DateTimeOriginal'), '')",
        Sort::Flag => "CASE flag WHEN 'pick' THEN 2 WHEN 'reject' THEN 0 ELSE 1 END",
    };
    format!(
        "{field} {}, seq ASC",
        if descending { "DESC" } else { "ASC" }
    )
}

fn filtering(
    filter: &CollectionFilter,
    db: &Connection,
    values: &mut Vec<Value>,
) -> Result<String> {
    let check_date = |value: &str| {
        value.len() == 19
            && value.bytes().enumerate().all(|(i, b)| match i {
                4 | 7 | 13 | 16 => b == b':',
                10 => b == b' ',
                _ => b.is_ascii_digit(),
            })
    };
    if !valid_labels(&filter.tags)
        || !valid_labels(&filter.groups)
        || filter.min_rating.is_some_and(|r| r > 5)
        || filter.max_rating.is_some_and(|r| r > 5)
        || filter
            .min_rating
            .zip(filter.max_rating)
            .is_some_and(|(a, b)| a > b)
        || filter
            .captured_from
            .as_deref()
            .into_iter()
            .chain(filter.captured_through.as_deref())
            .any(|v| !check_date(v))
        || filter
            .captured_from
            .as_ref()
            .zip(filter.captured_through.as_ref())
            .is_some_and(|(a, b)| a > b)
    {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            "invalid labels, rating range or Exif capture date range",
        ));
    }
    let mut conditions = Vec::new();
    let mut push = |sql: &str, value: Value| {
        values.push(value);
        conditions.push(sql.replace("{}", &format!("?{}", values.len())));
    };
    if !filter.ids.is_empty() {
        let ids = filter
            .ids
            .iter()
            .map(|id| Ok(photo_in(db, id)?.id))
            .collect::<Result<Vec<_>>>()?;
        push(
            "photos.id IN (SELECT value FROM json_each({}))",
            serde_json::to_string(&ids)?.into(),
        );
    }
    for (sql, list) in [
        (
            "flag IN (SELECT value FROM json_each({}))",
            serde_json::to_string(&filter.flags)?,
        ),
        (
            "json_extract(source_json,'$.format') IN (SELECT value FROM json_each({}))",
            serde_json::to_string(&filter.formats)?,
        ),
        (
            "coalesce((SELECT status FROM photo_reviews WHERE photo_id=photos.id), 'unreviewed') IN (SELECT value FROM json_each({}))",
            serde_json::to_string(&filter.review)?,
        ),
        (
            "EXISTS (SELECT 1 FROM photo_labels WHERE photo_id=photos.id AND kind='tag' AND label IN (SELECT value FROM json_each({})))",
            serde_json::to_string(&filter.tags)?,
        ),
        (
            "EXISTS (SELECT 1 FROM photo_labels WHERE photo_id=photos.id AND kind='group' AND label IN (SELECT value FROM json_each({})))",
            serde_json::to_string(&filter.groups)?,
        ),
        (
            "EXISTS (SELECT 1 FROM json_each((SELECT graph FROM revisions WHERE revisions.id=photos.current), '$.operations') AS op WHERE json_extract(op.value,'$.id') IN (SELECT value FROM json_each({})))",
            serde_json::to_string(&filter.operations)?,
        ),
        (
            "EXISTS (SELECT 1 FROM json_each((SELECT graph FROM revisions WHERE revisions.id=photos.current), '$.operations') AS op WHERE json_extract(op.value,'$.adjustment.type') IN (SELECT value FROM json_each({})))",
            serde_json::to_string(&filter.operation_types)?,
        ),
        (
            "EXISTS (SELECT 1 FROM json_each((SELECT graph FROM revisions WHERE revisions.id=photos.current), '$.operations') AS op WHERE json_extract(op.value,'$.preset.preset_id') IN (SELECT value FROM json_each({})))",
            serde_json::to_string(&filter.presets)?,
        ),
    ] {
        if list != "[]" {
            push(sql, list.into());
        }
    }
    for (sql, value) in [
        (
            "rating >= {}",
            filter.min_rating.map(|r| Value::Integer(i64::from(r))),
        ),
        (
            "rating <= {}",
            filter.max_rating.map(|r| Value::Integer(i64::from(r))),
        ),
        (
            "coalesce(json_extract(source_json,'$.exif.DateTimeOriginal'),'') >= {}",
            filter.captured_from.clone().map(Value::Text),
        ),
        (
            "coalesce(json_extract(source_json,'$.exif.DateTimeOriginal'),'~') <= {}",
            filter.captured_through.clone().map(Value::Text),
        ),
        (
            "(current <> initial) = {}",
            filter.edited.map(|v| Value::Integer(i64::from(v))),
        ),
    ] {
        if let Some(value) = value {
            push(sql, value);
        }
    }
    Ok(if conditions.is_empty() {
        "1".into()
    } else {
        conditions.join(" AND ")
    })
}

fn catalog(db: &Connection, id: Uuid) -> Result<CollectionMetadata> {
    let id = id.to_string();
    let status: Option<String> = db
        .query_row(
            "SELECT status FROM photo_reviews WHERE photo_id=?1",
            [&id],
            |row| row.get(0),
        )
        .optional()?;
    let mut result = CollectionMetadata {
        review: status
            .map(|status| serde_json::from_value(serde_json::Value::String(status)))
            .transpose()?
            .unwrap_or_default(),
        ..Default::default()
    };
    let mut query =
        db.prepare("SELECT kind,label FROM photo_labels WHERE photo_id=?1 ORDER BY label")?;
    for row in query.query_map([&id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })? {
        let (kind, label) = row?;
        match kind.as_str() {
            "tag" => result.tags.push(label),
            _ => result.groups.push(label),
        }
    }
    Ok(result)
}

pub(crate) fn collection_in(
    db: &Connection,
    selection: &CollectionSelection,
    offset: u32,
    limit: u32,
) -> Result<Page<Photo>> {
    let mut values = Vec::new();
    let include = filtering(&selection.include, db, &mut values)?;
    let condition = match &selection.exclude {
        Some(exclude) => format!(
            "{include} AND NOT ({})",
            filtering(exclude, db, &mut values)?
        ),
        None => include,
    };
    let total: i64 = db.query_row(
        &format!("SELECT count(*) FROM photos WHERE {condition}"),
        params_from_iter(&values),
        |row| row.get(0),
    )?;
    let order = sort_order(selection.sort, selection.descending);
    let mut query = db.prepare(&format!("SELECT {PHOTO_COLUMNS} FROM photos WHERE {condition} ORDER BY {order} LIMIT {limit} OFFSET {offset}"))?;
    let items = query
        .query_map(params_from_iter(&values), row_photo)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Page {
        items,
        total: total as u64,
        limit,
        offset,
    })
}

impl Project {
    pub fn select_collection(
        &self,
        selection: &CollectionSelection,
        offset: u32,
        limit: u32,
    ) -> Result<Page<CollectionPhoto>> {
        validate_page(offset, limit)?;
        let tx = self.db.unchecked_transaction()?;
        let page = collection_in(&tx, selection, offset, limit)?;
        let items = page
            .items
            .into_iter()
            .map(|photo| {
                Ok(CollectionPhoto {
                    catalog: catalog(&tx, photo.id)?,
                    photo,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Page {
            items,
            total: page.total,
            limit: page.limit,
            offset: page.offset,
        })
    }

    pub fn set_collection_metadata(
        &mut self,
        photo: &str,
        metadata: CollectionMetadata,
        request: Option<&str>,
    ) -> Result<CollectionPhoto> {
        if !valid_labels(&metadata.tags) || !valid_labels(&metadata.groups) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "use up to 200 nonempty tags and groups (128 bytes each)",
            ));
        }
        self.mutation(request, &signature("photos catalog", &(photo, &metadata))?, |tx| {
            let photo = photo_in(tx, photo)?;
            let id = photo.id.to_string();
            tx.execute("DELETE FROM photo_labels WHERE photo_id=?1", [&id])?;
            for (kind, labels) in [("group", &metadata.groups), ("tag", &metadata.tags)] {
                for label in labels {
                    tx.execute("INSERT OR IGNORE INTO photo_labels (photo_id,kind,label) VALUES (?1,?2,?3)", params![id, kind, label])?;
                }
            }
            tx.execute("INSERT INTO photo_reviews (photo_id,status) VALUES (?1,?2) ON CONFLICT(photo_id) DO UPDATE SET status=excluded.status", params![id, metadata.review.key()])?;
            Ok(CollectionPhoto { catalog: catalog(tx, photo.id)?, photo })
        })
    }
}
