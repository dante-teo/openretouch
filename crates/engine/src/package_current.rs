use std::collections::{HashSet, VecDeque};

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::{
    Adjustment, BlemishSet, DonorSource, Error, ErrorCode, ExternalPreparation, FlyawaySet, Graph,
    LocalMask, NamedSample, Photo, ResolvedMask, Result, Retouch, SkinReference, VisionAnalysis,
};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Revision,
    Mask,
    Analysis,
    Preparation,
    Blemish,
    Flyaway,
}

impl Kind {
    fn key(self) -> &'static str {
        match self {
            Self::Revision => "revision",
            Self::Mask => "mask",
            Self::Analysis => "analysis",
            Self::Preparation => "preparation",
            Self::Blemish => "blemish",
            Self::Flyaway => "flyaway",
        }
    }
}

#[derive(Default)]
struct Reachable {
    seen: HashSet<(Kind, Uuid)>,
    queue: VecDeque<(Kind, Uuid)>,
}

impl Reachable {
    fn add(&mut self, kind: Kind, id: Uuid) {
        if self.seen.insert((kind, id)) {
            self.queue.push_back((kind, id));
        }
    }

    fn masks(&mut self, masks: &LocalMask) {
        for id in masks.ids() {
            self.add(Kind::Mask, id);
        }
    }

    fn graph(&mut self, db: &Connection, graph: Graph, flyaways: bool) -> Result<()> {
        for op in graph.operations {
            if let Some(revision) = op.anchor.and_then(|anchor| anchor.source_revision) {
                self.add(Kind::Revision, revision);
            }
            match op.adjustment {
                Adjustment::Localized { masks, .. } => self.masks(&masks),
                Adjustment::Retouch {
                    parameters,
                    masks,
                    group,
                    ..
                } => {
                    if let Some(masks) = masks {
                        self.masks(&masks);
                    }
                    if let Some(masks) = parameters.donor_masks() {
                        self.masks(masks);
                    }
                    if let Some(DonorSource::Revision { revision_id, .. }) =
                        parameters.donor_source()
                    {
                        self.add(Kind::Revision, *revision_id);
                    }
                    if let Some(source) = parameters
                        .texture()
                        .and_then(|settings| settings.recovery_source)
                    {
                        self.add(Kind::Revision, source.revision);
                    }
                    match parameters {
                        Retouch::Liquify {
                            anatomy: Some(anatomy),
                            ..
                        } => self.add(Kind::Analysis, anatomy.identity().1),
                        Retouch::Skin { correction } => {
                            if let Some(settings) = correction.harmonization() {
                                for masks in settings.reference_masks() {
                                    self.masks(masks);
                                }
                            }
                            if let Some(SkinReference::Region { mask }) = correction.reference() {
                                self.add(Kind::Mask, *mask);
                            }
                        }
                        _ => {}
                    }
                    if let Some(id) = group
                        && flyaways
                        && db
                            .query_row(
                                "SELECT 1 FROM flyaway_sets WHERE id=?1",
                                [id.to_string()],
                                |_| Ok(()),
                            )
                            .optional()?
                            .is_some()
                    {
                        self.add(Kind::Flyaway, id);
                    }
                    if let Some(id) = group
                        && db
                            .query_row(
                                "SELECT 1 FROM blemish_sets WHERE id=?1",
                                [id.to_string()],
                                |_| Ok(()),
                            )
                            .optional()?
                            .is_some()
                    {
                        self.add(Kind::Blemish, id);
                    }
                }
                Adjustment::ExternalPatch { parameters, .. } => {
                    self.add(Kind::Preparation, parameters.preparation);
                    if let Some(masks) = parameters.masks {
                        self.masks(&masks);
                    }
                    if let Some(restoration) = parameters.blend.restoration {
                        self.masks(&restoration.masks);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

fn parse_id(raw: &str) -> Result<Uuid> {
    Uuid::parse_str(raw).map_err(|_| {
        Error::new(
            ErrorCode::InvalidProject,
            format!("invalid dependency ID {raw}"),
        )
    })
}

fn record<T: DeserializeOwned>(db: &Connection, sql: &str, id: Uuid) -> Result<T> {
    let raw: String = db
        .query_row(sql, [id.to_string()], |row| row.get(0))
        .optional()?
        .ok_or_else(|| {
            Error::new(
                ErrorCode::InvalidProject,
                format!("missing current snapshot dependency {id}"),
            )
        })?;
    serde_json::from_str(&raw).map_err(|e| {
        Error::new(
            ErrorCode::InvalidProject,
            format!("invalid dependency {id}: {e}"),
        )
    })
}

fn has_flyaways(db: &Connection) -> Result<bool> {
    let schema: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    Ok(schema >= 12)
}

fn reachable(db: &Connection, photos: &[Photo]) -> Result<Reachable> {
    let flyaways = has_flyaways(db)?;
    let mut keep = Reachable::default();
    for photo in photos {
        keep.add(Kind::Revision, photo.initial_revision);
        keep.add(Kind::Revision, photo.current_revision);
    }
    // Retain intentionally saved, reusable project data along with material required by the active edits.
    for (sql, kind) in [
        (
            "SELECT s.analysis_id FROM vision_subjects s WHERE EXISTS (SELECT 1 FROM subject_roles r WHERE r.subject_id=s.id) OR EXISTS (SELECT 1 FROM subject_regions r WHERE r.subject_id=s.id)",
            Kind::Analysis,
        ),
        ("SELECT mask_id FROM subject_regions", Kind::Mask),
        (
            "SELECT m.id FROM resolved_masks m JOIN photos p ON p.id=m.photo_id WHERE json_extract(m.record,'$.anchor.revision_id')=p.current",
            Kind::Mask,
        ),
        (
            "SELECT a.id FROM vision_analyses a JOIN photos p ON p.id=a.photo_id WHERE json_extract(a.record,'$.input.revision_id')=p.current",
            Kind::Analysis,
        ),
        (
            "SELECT e.id FROM external_preparations e JOIN photos p ON p.id=e.photo_id WHERE json_extract(e.record,'$.manifest.source_revision')=p.current",
            Kind::Preparation,
        ),
        (
            "SELECT b.id FROM blemish_sets b JOIN photos p ON p.id=b.photo_id WHERE b.revision_id=p.current",
            Kind::Blemish,
        ),
    ] {
        let mut query = db.prepare(sql)?;
        for row in query.query_map([], |row| row.get::<_, String>(0))? {
            keep.add(kind, parse_id(&row?)?);
        }
    }
    {
        let mut samples = db.prepare("SELECT record FROM color_samples")?;
        for raw in samples.query_map([], |row| row.get::<_, String>(0))? {
            let sample: NamedSample = serde_json::from_str(&raw?)?;
            if let Some(revision) = sample.revision_id {
                keep.add(Kind::Revision, revision);
            }
        }
    }

    if flyaways {
        let mut query = db.prepare("SELECT f.id FROM flyaway_sets f JOIN photos p ON p.id=f.photo_id WHERE f.revision_id=p.current")?;
        for row in query.query_map([], |row| row.get::<_, String>(0))? {
            keep.add(Kind::Flyaway, parse_id(&row?)?);
        }
    }
    while let Some((kind, id)) = keep.queue.pop_front() {
        match kind {
            Kind::Revision => {
                let graph = record(db, "SELECT graph FROM revisions WHERE id=?1", id)?;
                keep.graph(db, graph, flyaways)?;
            }
            Kind::Mask => {
                let mask: ResolvedMask =
                    record(db, "SELECT record FROM resolved_masks WHERE id=?1", id)?;
                for revision in std::iter::once(&mask.anchor)
                    .chain(&mask.color_dependencies)
                    .chain(&mask.semantic_dependencies)
                {
                    keep.add(Kind::Revision, revision.revision_id);
                }
                for dependency in mask.dependencies {
                    keep.add(Kind::Mask, dependency);
                }
                for analysis in mask.model_analysis {
                    keep.add(Kind::Analysis, analysis);
                }
            }
            Kind::Analysis => {
                let analysis: VisionAnalysis =
                    record(db, "SELECT record FROM vision_analyses WHERE id=?1", id)?;
                keep.add(Kind::Revision, analysis.input.revision_id);
            }
            Kind::Preparation => {
                let prepared: ExternalPreparation = record(
                    db,
                    "SELECT record FROM external_preparations WHERE id=?1",
                    id,
                )?;
                keep.add(Kind::Revision, prepared.manifest.source_revision);
                if let Some(masks) = &prepared.masks {
                    keep.masks(masks);
                }
                for mask in prepared.manifest.masks {
                    keep.add(Kind::Mask, mask.mask_id);
                }
            }
            Kind::Flyaway => {
                let set: FlyawaySet =
                    record(db, "SELECT record FROM flyaway_sets WHERE id=?1", id)?;
                keep.add(Kind::Revision, set.revision_id);
                keep.masks(&set.parameters.masks);
                for mask in set.parameters.context_masks() {
                    keep.add(Kind::Mask, mask);
                }
            }
            Kind::Blemish => {
                let set: BlemishSet =
                    record(db, "SELECT record FROM blemish_sets WHERE id=?1", id)?;
                keep.add(Kind::Revision, set.revision_id);
                keep.masks(&set.parameters.masks);
            }
        }
    }

    Ok(keep)
}

pub(super) fn prune(tx: &Transaction<'_>, photos: &[Photo]) -> Result<u64> {
    let keep = reachable(tx, photos)?;
    let visible: HashSet<_> = photos
        .iter()
        .flat_map(|p| [p.initial_revision, p.current_revision])
        .collect();
    tx.execute_batch(
        "CREATE TEMP TABLE package_keep (kind TEXT, id TEXT, PRIMARY KEY(kind,id));
                      DELETE FROM redo; DELETE FROM snapshot_revisions;",
    )?;
    {
        let mut keep_row = tx.prepare("INSERT INTO package_keep VALUES (?1,?2)")?;
        let mut hide = tx.prepare("INSERT INTO snapshot_revisions VALUES (?1)")?;
        for (kind, id) in keep.seen {
            let name = id.to_string();
            keep_row.execute(params![kind.key(), name])?;
            if kind == Kind::Revision && !visible.contains(&id) {
                hide.execute([&name])?;
            }
        }
    }
    if has_flyaways(tx)? {
        tx.execute("DELETE FROM flyaway_sets WHERE id NOT IN (SELECT id FROM package_keep WHERE kind='flyaway')", [])?;
    }
    // Rebase the visible history on the unedited import. The IDs and graphs of retained
    // snapshots are unchanged, so anchors and pinned input stages retain their meaning.
    tx.execute_batch(
        "UPDATE revisions SET parent=(SELECT initial FROM photos WHERE photos.id=revisions.photo_id)
             WHERE id IN (SELECT id FROM package_keep WHERE kind='revision') AND id NOT IN (SELECT initial FROM photos);
         DELETE FROM blemish_sets WHERE id NOT IN (SELECT id FROM package_keep WHERE kind='blemish');
         DELETE FROM external_preparations WHERE id NOT IN (SELECT id FROM package_keep WHERE kind='preparation');
         DELETE FROM subject_laterality WHERE subject_id IN (
             SELECT id FROM vision_subjects WHERE analysis_id NOT IN (SELECT id FROM package_keep WHERE kind='analysis'));
         DELETE FROM vision_subjects WHERE analysis_id NOT IN (SELECT id FROM package_keep WHERE kind='analysis');
         DELETE FROM vision_analyses WHERE id NOT IN (SELECT id FROM package_keep WHERE kind='analysis');
         DELETE FROM resolved_masks WHERE id NOT IN (SELECT id FROM package_keep WHERE kind='mask');
         DELETE FROM selection_recipes WHERE NOT EXISTS (
             SELECT 1 FROM resolved_masks WHERE recipe_id=selection_recipes.id AND recipe_version=selection_recipes.version);
         DELETE FROM revisions WHERE id NOT IN (SELECT id FROM package_keep WHERE kind='revision');
         DROP TABLE package_keep;",
    )?;
    support_count(tx)
}

pub(super) fn validate(db: &Connection, photos: &[Photo], support: u64) -> Result<()> {
    let broken = db.query_row(
        "SELECT 1 FROM revisions r JOIN photos p ON r.photo_id=p.id
         WHERE (r.id IN (p.initial,p.current)) = EXISTS (SELECT 1 FROM snapshot_revisions s WHERE s.id=r.id)
            OR (r.id<>p.initial AND r.parent IS NOT p.initial)
         UNION ALL SELECT 1 FROM redo LIMIT 1",
        [], |_| Ok(()),
    ).optional()?.is_some();
    if broken || support_count(db)? != support {
        return Err(Error::new(
            ErrorCode::InvalidProject,
            "current-revision package contains inconsistent history",
        ));
    }
    let mut expected = reachable(db, photos)?.seen;
    let flyaways = has_flyaways(db)?;
    for (table, kind) in [
        ("revisions", Kind::Revision),
        ("resolved_masks", Kind::Mask),
        ("vision_analyses", Kind::Analysis),
        ("external_preparations", Kind::Preparation),
        ("blemish_sets", Kind::Blemish),
        ("flyaway_sets", Kind::Flyaway),
    ] {
        if kind == Kind::Flyaway && !flyaways {
            continue;
        }
        let mut query = db.prepare(&format!("SELECT id FROM {table}"))?;
        for row in query.query_map([], |row| row.get::<_, String>(0))? {
            let id = parse_id(&row?)?;
            if !expected.remove(&(kind, id)) {
                return Err(Error::new(
                    ErrorCode::InvalidProject,
                    format!("unreferenced record {id} in current-revision package"),
                ));
            }
        }
    }
    if !expected.is_empty() {
        return Err(Error::new(
            ErrorCode::InvalidProject,
            "current-revision package is missing dependency records",
        ));
    }
    Ok(())
}

fn support_count(db: &Connection) -> Result<u64> {
    Ok(
        db.query_row("SELECT count(*) FROM snapshot_revisions", [], |row| {
            row.get::<_, i64>(0)
        })? as u64,
    )
}
