use std::collections::BTreeMap;

use openretouch_engine::{Batch, BatchStatus, Error, ReviewVerification, Revision};
use schemars::JsonSchema;
use serde::Serialize;
use uuid::Uuid;

use crate::Response;

#[derive(Serialize, JsonSchema)]
pub struct BatchReceipt {
    id: Uuid,
    status: BatchStatus,
    photo_count: usize,
    counts: BTreeMap<BatchStatus, usize>,
    applied_operations: usize,
    planned_outputs: usize,
    completed_outputs: usize,
    incomplete_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    incomplete: Vec<IncompletePhoto>,
}

#[derive(Serialize, JsonSchema)]
struct IncompletePhoto {
    short_id: String,
    status: BatchStatus,
    revision: Uuid,
    issues: usize,
    output_failures: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    first_output_failure: Option<OutputFailure>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<Error>,
}

#[derive(Serialize, JsonSchema)]
struct OutputFailure {
    path: std::path::PathBuf,
    error: Error,
}

pub fn batch(batch: Batch, details: bool) -> Response {
    if details {
        return Response::Batch(batch);
    }
    let mut result = BatchReceipt {
        id: batch.id,
        status: batch.status,
        photo_count: batch.photos.len(),
        counts: BTreeMap::new(),
        applied_operations: 0,
        planned_outputs: 0,
        completed_outputs: 0,
        incomplete_count: 0,
        incomplete: Vec::new(),
    };
    for photo in batch.photos {
        *result.counts.entry(photo.status).or_default() += 1;
        result.applied_operations += photo.applied_operations.len();
        result.planned_outputs += photo.outputs.len();
        result.completed_outputs += photo.completed_outputs();
        if matches!(
            photo.status,
            BatchStatus::Completed | BatchStatus::Pending | BatchStatus::Running
        ) {
            continue;
        }
        result.incomplete_count += 1;
        if result.incomplete.len() < 20 {
            result.incomplete.push(IncompletePhoto {
                short_id: photo.short_id,
                status: photo.status,
                revision: photo.result_revision.unwrap_or(photo.input_revision),
                issues: photo.issues.len(),
                output_failures: photo.output_errors.iter().flatten().count(),
                first_output_failure: photo.outputs.into_iter().zip(photo.output_errors).find_map(
                    |(output, error)| {
                        error.map(|error| OutputFailure {
                            path: output.path,
                            error,
                        })
                    },
                ),
                error: photo.error,
            });
        }
    }
    Response::BatchReceipt(result)
}

#[derive(Serialize, JsonSchema)]
pub struct CorrectionAcceptance {
    photo_id: Uuid,
    revision: Uuid,
    operation: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    verification: Option<ReviewVerification>,
    #[serde(skip_serializing_if = "Option::is_none")]
    verification_error: Option<Error>,
}

impl CorrectionAcceptance {
    pub fn new(
        revision: Revision,
        operation: Uuid,
        verification: Result<ReviewVerification, Error>,
    ) -> Self {
        let (verification, verification_error) = match verification {
            Ok(result) => (Some(result), None),
            Err(error) => (None, Some(error)),
        };
        Self {
            photo_id: revision.photo_id,
            revision: revision.id,
            operation,
            verification,
            verification_error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openretouch_engine::{ErrorCode, Graph};

    #[test]
    fn committed_correction_reports_a_separate_verification_error() {
        let photo_id = Uuid::new_v4();
        let revision = Uuid::new_v4();
        let operation = Uuid::new_v4();
        let receipt = CorrectionAcceptance::new(
            Revision {
                id: revision,
                photo_id,
                parent_id: None,
                created_at: 0,
                graph: Graph::default(),
            },
            operation,
            Err(Error::new(
                ErrorCode::SourceModified,
                "source changed during verification",
            )),
        );
        let envelope = serde_json::to_value(Response::CorrectionAcceptance(receipt)).unwrap();
        assert_eq!(envelope["kind"], "correction_acceptance");
        let data = &envelope["data"];
        assert_eq!(data["photo_id"], photo_id.to_string());
        assert_eq!(data["revision"], revision.to_string());
        assert_eq!(data["operation"], operation.to_string());
        assert_eq!(data["verification_error"]["code"], "source_modified");
        assert!(data.get("verification").is_none());
    }
}
