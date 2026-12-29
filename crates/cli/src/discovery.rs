use std::collections::BTreeSet;

use clap::{CommandFactory, ValueEnum};
use openretouch_engine::{
    Adjustment, Error, ErrorCode, Operation, Result, Revision, VisionCapabilities, doctor,
};
use schemars::{JsonSchema, schema_for};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{commands::Cli, protocol::Response};

#[derive(Serialize, JsonSchema)]
pub(crate) struct Capabilities {
    protocol: u32,
    pub(crate) commands: Vec<String>,
    pub(crate) supported: Vec<&'static str>,
    pub(crate) unsupported: Vec<&'static str>,
    pub(crate) optional_features: Vec<&'static str>,
    optional_vision: VisionCapabilities,
}

fn capabilities() -> Capabilities {
    let commands = Cli::command()
        .get_subcommands()
        .map(|command| command.get_name().to_owned())
        .collect();
    Capabilities {
        protocol: crate::protocol::PROTOCOL,
        commands,
        optional_features: vec![
            "semantic_segmentation",
            "subject_detection",
            "face_landmarks",
            "pose_landmarks",
            "sam2",
        ],
        optional_vision: VisionCapabilities::discover(),
        supported: vec![
            "skill_install",
            "skill_show",
            "jpeg_import",
            "png_import",
            "tiff_import",
            "heic_import",
            "raw_import",
            "raw_development",
            "jpeg_export",
            "png_export",
            "tiff_export",
            "output_profiles",
            "metadata_policies",
            "geometry",
            "lens_profile",
            "references",
            "color_sampling",
            "reference_matching",
            "presets",
            "semantic_preset_sync",
            "style_groups",
            "style_strength_comparison",
            "persistent_soft_masks",
            "localized_adjustments",
            "mask_protection",
            "mask_inspection",
            "mask_algebra",
            "native_mask_boundary_refinement",
            "cropped_mask_patches",
            "source_color_selections",
            "operation_comparison",
            "clipping_visualization",
            "icc",
            "exposure",
            "photographic_adjustments",
            "curves",
            "color_grading",
            "crop",
            "roi",
            "comparison",
            "contact_sheet",
            "batch_visual_review",
            "correction_trials",
            "revision_edit_trials",
            "final_clipping_assessment",
            "incremental_review_verification",
            "history",
            "jobs",
            "export_verification",
            "export_presets",
            "collection_selection",
            "batch_recipes",
            "export_resize",
            "jpeg_subsampling",
            "watermark_presets",
            "portable_project_directories",
            "operation_migration",
            "current_revision_packages",
            "mapped_reshape_recipes",
            "healing",
            "classical_inpainting",
            "cloning",
            "skin_retouching",
            "skin_glare_reduction",
            "spatial_skin_harmonization",
            "frequency_separation",
            "dodge_and_burn",
            "liquify",
            "constrained_liquify",
            "contour_proposals",
            "retouch_evidence",
            "blemish_review",
            "flyaway_review",
            "strand_repair",
            "semantic_upper_arm_reshape",
            "semantic_face_reshape",
            "semantic_waist_reshape",
            "semantic_leg_reshape",
            "semantic_retouch_presets",
            "external_patch_integration",
            "external_patch_registration",
            "regional_pixel_sources",
            "export_review",
            "quality_strength_comparison",
            "generative_portrait_restoration",
            "single_file_projects",
        ],
        unsupported: vec!["generative_editing", "project_archive", "gui"],
    }
}

pub(crate) fn discover(
    feature: Option<String>,
    category: Option<Category>,
    details: bool,
) -> Result<Response> {
    match (feature, category, details) {
        (None, Some(category), _) => Ok(Response::CapabilityCategory(category.describe())),
        (None, _, true) => Ok(Response::Capabilities(capabilities())),
        (None, _, _) => Ok(Response::CapabilityIndex(CapabilityIndex::new())),
        (Some(feature), _, _) => {
            let capabilities = capabilities();
            if capabilities.supported.contains(&feature.as_str()) {
                Ok(Response::Supported(feature))
            } else if capabilities.optional_features.contains(&feature.as_str())
                && capabilities.optional_vision.compatible_platform
            {
                Ok(Response::VisionModels(capabilities.optional_vision))
            } else {
                Err(Error::new(
                    ErrorCode::Unsupported,
                    format!("capability {feature} is unavailable"),
                ))
            }
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Category {
    Adjustments,
    Regions,
    Retouch,
    Inspection,
    Delivery,
    Dependencies,
}

#[derive(Serialize, JsonSchema)]
pub struct CapabilityIndex {
    categories: Vec<String>,
    pub(crate) category_query: &'static str,
    pub(crate) schema_query: &'static str,
}

impl CapabilityIndex {
    pub fn new() -> Self {
        Self {
            categories: Category::value_variants()
                .iter()
                .map(|item| {
                    item.to_possible_value()
                        .expect("visible category")
                        .get_name()
                        .to_owned()
                })
                .collect(),
            category_query: "capabilities --category CATEGORY",
            schema_query: "schema CONTRACT --variant NAME",
        }
    }
}

#[derive(Serialize, JsonSchema)]
pub struct CapabilityCategory {
    category: String,
    workflows: &'static [&'static str],
    schemas: &'static [&'static str],
    #[serde(skip_serializing_if = "Value::is_null")]
    details: Value,
}

fn variants<T: JsonSchema>() -> Vec<String> {
    let value = serde_json::to_value(schema_for!(T)).expect("schema serializes");
    value["oneOf"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(tag)
        .map(str::to_owned)
        .collect()
}

impl Category {
    pub fn describe(self) -> CapabilityCategory {
        use openretouch_engine::{Photographic, Region, Retouch, SkinCorrection};
        let (workflows, schemas, details): (&[_], &[_], _) = match self {
            Self::Adjustments => (
                &[
                    "op apply",
                    "op apply --preflight",
                    "op list",
                    "samples match",
                    "styles",
                    "op lens-profile",
                ],
                &[
                    "compound-request",
                    "compound-preflight",
                    "adjustment",
                    "photographic",
                    "match-settings",
                ],
                json!({
                    "operations": variants::<Adjustment>(),
                    "operators": variants::<Photographic>(),
                    "local_support": "Use localized for a resolved target, exclusions and hard or soft protections. Verify coverage with masks effective before delivery.",
                    "geometry": "Coordinates are orientation-corrected source pixels unless a command explicitly specifies the revision grid.",
                }),
            ),
            Self::Regions => (
                &[
                    "vision analyze",
                    "subjects bind-role",
                    "subjects bind-region",
                    "masks resolve",
                    "masks effective",
                ],
                &[
                    "region",
                    "selection-definition",
                    "resolve-selection",
                    "local-mask",
                    "vision-config",
                ],
                json!({
                    "regions": serde_json::to_value(schema_for!(Region)).expect("schema serializes")["enum"],
                    "selections": variants::<openretouch_engine::SelectionDefinition>(),
                    "constraint": "Verify coverage and anatomical laterality on the intended subject. A named role resolves only to an explicit binding.",
                }),
            ),
            Self::Retouch => (
                &[
                    "op apply",
                    "retouch report",
                    "retouch detect",
                    "retouch hair",
                    "retouch propose-contour",
                    "external prepare",
                    "external import",
                    "external preview",
                    "external apply",
                    "external portrait",
                    "external accept-portrait",
                ],
                &[
                    "retouch",
                    "skin-correction",
                    "contour-reshape",
                    "external-request",
                    "import-external",
                    "portrait-request",
                    "portrait-review",
                    "patch-application",
                    "patch-review",
                    "patch-sources",
                    "source-report",
                ],
                json!({
                    "tools": variants::<Retouch>(),
                    "skin_corrections": variants::<SkinCorrection>(),
                    "qualified_defaults": {"skin_color": "harmonize", "texture": "frequency", "hair": "repair mode strand"},
                    "constraint": "Review native-scale support and protections before geometry, and inspect donor, repair or alignment evidence when applicable.",
                }),
            ),
            Self::Inspection => (
                &[
                    "inspect image",
                    "inspect compare",
                    "inspect roi",
                    "inspect operation",
                    "inspect contact",
                    "inspect quality",
                    "inspect upscale",
                    "masks effective",
                    "coords map",
                    "review batch",
                    "review export",
                    "review inspect",
                    "review trial",
                    "review trial-edits",
                    "review accept-edits",
                    "review verify",
                ],
                &[
                    "artifact",
                    "coordinates",
                    "review-intent",
                    "export-review",
                    "upscale-comparison",
                    "review-locations",
                    "review-finding",
                    "correction-trial-request",
                    "revision-trial-request",
                ],
                json!({
                    "defaults": {"image_long_edge": 1600, "compare_long_edge": 1200, "review_artifacts": "opt in"},
                    "coordinates": "Use the job and panel mapping for artifact points. Review evidence carries its own source mappings.",
                }),
            ),
            Self::Delivery => (
                &[
                    "photos select",
                    "presets synchronize",
                    "styles set",
                    "batch plan",
                    "batch run",
                    "batch resume",
                    "batch photos",
                    "export",
                    "jobs verify",
                ],
                &[
                    "collection-selection",
                    "batch-request",
                    "export-options",
                    "export-preset",
                ],
                Value::Null,
            ),
            Self::Dependencies => {
                let runtime = doctor();
                let vision = openretouch_engine::VisionCapabilities::discover();
                (
                    &["doctor", "vision models", "vision check"],
                    &["vision-config", "raw-settings"],
                    json!({
                        "heic": {"dependency": "libheif", "available": runtime.libheif.is_some()},
                        "raw": {"dependency": "RawTherapee 5.13", "path": runtime.rawtherapee_path},
                        "fast": {
                            "dependency": "openretouch-upscale, NMKD ONNX model and ONNX Runtime",
                            "check_installation": "doctor --fast",
                        },
                        "semantic_vision": {
                            "compatible_platform": vision.compatible_platform,
                            "dependency": "local vision worker, runtimes and model bundle",
                            "check_installation": "vision check INSTALLATION",
                        },
                        "external_processing": "The caller runs the external tool and imports its result.",
                    }),
                )
            }
        };
        CapabilityCategory {
            category: self
                .to_possible_value()
                .expect("visible category")
                .get_name()
                .to_owned(),
            workflows,
            schemas,
            details,
        }
    }
}

pub fn scope_schema(mut schema: Value, variant: &str) -> Result<Value> {
    fn collect_refs(value: &Value, refs: &mut BTreeSet<String>) {
        match value {
            Value::Object(values) => {
                if let Some(name) = values
                    .get("$ref")
                    .and_then(Value::as_str)
                    .and_then(|reference| reference.strip_prefix("#/$defs/"))
                {
                    refs.insert(name.to_owned());
                }
                for child in values.values() {
                    collect_refs(child, refs);
                }
            }
            Value::Array(values) => {
                for child in values {
                    collect_refs(child, refs);
                }
            }
            _ => {}
        }
    }

    let root = schema.as_object_mut().expect("object schema");
    for key in ["oneOf", "anyOf"] {
        let Some(choices) = root.get_mut(key).and_then(Value::as_array_mut) else {
            continue;
        };
        let names: Vec<_> = choices.iter().filter_map(tag).collect();
        let Some(index) = choices
            .iter()
            .position(|choice| tag(choice) == Some(variant))
        else {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                format!(
                    "unknown schema variant {variant:?}; available: {}",
                    names.join(", ")
                ),
            ));
        };
        let selected = choices.swap_remove(index);
        *choices = vec![selected];
        let available = root.remove("$defs").unwrap_or_default();
        let mut pending = BTreeSet::new();
        let mut used = serde_json::Map::new();
        for value in root.values() {
            collect_refs(value, &mut pending);
        }
        while let Some(name) = pending.pop_first() {
            if !used.contains_key(&name)
                && let Some(definition) = available.get(&name)
            {
                collect_refs(definition, &mut pending);
                used.insert(name, definition.clone());
            }
        }
        if !used.is_empty() {
            root.insert("$defs".into(), Value::Object(used));
        }
        return Ok(schema);
    }
    Err(Error::new(
        ErrorCode::InvalidArgument,
        "this schema has no tagged variants",
    ))
}

fn tag(value: &Value) -> Option<&str> {
    value
        .get("properties")?
        .as_object()?
        .values()
        .find_map(|property| property.get("const").and_then(Value::as_str))
}

#[derive(Serialize, JsonSchema)]
pub struct Operations {
    photo_id: Uuid,
    revision: Uuid,
    operations: Vec<OperationSummary>,
}

#[derive(Serialize, JsonSchema)]
struct OperationSummary {
    id: Uuid,
    adjustment: &'static str,
    enabled: bool,
    strength: f64,
    effective_strength: f64,
}

#[derive(Serialize, JsonSchema)]
pub struct OperationDefinition {
    photo_id: Uuid,
    revision: Uuid,
    effective_strength: f64,
    operation: Operation,
}

impl Operations {
    pub fn from_revision(revision: &Revision) -> Self {
        Self {
            photo_id: revision.photo_id,
            revision: revision.id,
            operations: revision
                .graph
                .operations
                .iter()
                .map(|op| OperationSummary {
                    id: op.id,
                    adjustment: match op.adjustment {
                        Adjustment::Exposure { .. } => "exposure",
                        Adjustment::Crop { .. } => "crop",
                        Adjustment::LensProfile { .. } => "lens_profile",
                        Adjustment::Geometry { .. } => "geometry",
                        Adjustment::Photographic { .. } => "photographic",
                        Adjustment::Retouch { .. } => "retouch",
                        Adjustment::ExternalPatch { .. } => "external_patch",
                        Adjustment::Localized { .. } => "localized",
                    },
                    enabled: op.enabled,
                    strength: op.strength,
                    effective_strength: revision.graph.operation_strength(op),
                })
                .collect(),
        }
    }
}

impl OperationDefinition {
    pub fn from_revision(revision: Revision, id: Uuid) -> Result<Self> {
        let op = revision
            .graph
            .operations
            .iter()
            .find(|op| op.id == id)
            .ok_or_else(|| {
                Error::new(
                    ErrorCode::NotFound,
                    format!("operation {id} was not found in revision {}", revision.id),
                )
            })?;
        Ok(Self {
            photo_id: revision.photo_id,
            revision: revision.id,
            effective_strength: revision.graph.operation_strength(op),
            operation: op.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::commands::{Cli, run};
    use clap::Parser;
    use serde_json::{Value, json};

    fn query(args: &[&str]) -> Value {
        let cli = Cli::try_parse_from(
            ["openretouch", "--json"]
                .into_iter()
                .chain(args.iter().copied()),
        )
        .unwrap();
        let response = run(cli).unwrap();
        serde_json::to_value(response).unwrap()["data"].take()
    }

    #[test]
    fn capability_categories_advertise_working_commands_and_schemas() {
        let index = query(&["capabilities"]);
        let details = query(&["capabilities", "--details"]);
        let mut help = std::collections::BTreeSet::new();
        let mut schemas = std::collections::BTreeSet::new();
        for command in details["commands"].as_array().unwrap() {
            help.insert(vec![command.as_str().unwrap().to_owned()]);
        }
        let categories = index["categories"].as_array().unwrap();
        assert!(categories.contains(&json!("regions")));
        for category in categories {
            let category = category.as_str().unwrap();
            let report = query(&["capabilities", "--category", category]);
            assert_eq!(report["category"], category);
            if category == "regions" {
                assert!(
                    report["details"]["regions"]
                        .as_array()
                        .unwrap()
                        .contains(&json!("neck"))
                );
            }
            for workflow in report["workflows"].as_array().unwrap() {
                help.insert(
                    workflow
                        .as_str()
                        .unwrap()
                        .split_whitespace()
                        .map(str::to_owned)
                        .collect(),
                );
            }
            for contract in report["schemas"].as_array().unwrap() {
                schemas.insert(contract.as_str().unwrap().to_owned());
            }
        }
        for command in help {
            let error = Cli::try_parse_from(
                ["openretouch"]
                    .into_iter()
                    .chain(command.iter().map(String::as_str))
                    .chain(["--help", "--json"]),
            )
            .err()
            .unwrap_or_else(|| panic!("expected help for {command:?}"));
            assert_eq!(
                error.kind(),
                clap::error::ErrorKind::DisplayHelp,
                "{command:?}: {error}"
            );
        }
        assert!(schemas.contains("photographic"));
        for contract in schemas {
            let full = query(&["schema", &contract]);
            assert!(full["$schema"].is_string(), "{contract}");
            if contract == "photographic" {
                let single = query(&["schema", "photographic", "--variant", "curve"]);
                assert_eq!(single["oneOf"].as_array().unwrap().len(), 1);
                assert_eq!(
                    single["oneOf"][0]["properties"]["operator"]["const"],
                    "curve"
                );
                assert!(single["$defs"]["CurvePoint"].is_object());
                assert!(full["oneOf"].as_array().unwrap().len() > 1);
                assert!(single.to_string().len() * 2 < full.to_string().len());
            }
        }
    }
}
