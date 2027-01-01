use serde::Serialize;

/// A single selectable model variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelVariant {
    pub label: String,
    pub kind: String,
    pub hugging_face_id: String,
    pub name: String,
    pub description: String,
}

/// One upstream format/repository of a model family, e.g. GGUF or NVFP4.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelFormat {
    pub format: String,
    pub repository: String,
    pub variants: Vec<ModelVariant>,
}

/// A model family with its formats and variants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelFamily {
    pub family: String,
    pub description: String,
    pub formats: Vec<ModelFormat>,
}

struct FormatSpec {
    format: &'static str,
    repository: &'static str,
    /// GGUF repositories select a quant variant by suffix; other formats use
    /// the repository id as-is (one variant per repository).
    selects_variant: bool,
    labels: &'static [&'static str],
}

struct FamilySpec {
    family: &'static str,
    description: &'static str,
    formats: &'static [FormatSpec],
}

const FORMAT_GGUF: &str = "GGUF";

const SPECS: &[FamilySpec] = &[
    FamilySpec {
        family: "Qwen4-35B-A3B",
        description: "Neuestes Qwen4-Modell, 1M-Token-Kontext, Text und Bilder.",
        formats: &[
            FormatSpec {
                format: FORMAT_GGUF,
                repository: "unsloth/Qwen4-35B-A3B-GGUF",
                selects_variant: true,
                labels: &[
                    "UD-IQ1_S",
                    "UD-IQ1_M",
                    "UD-IQ2_XXS",
                    "UD-IQ2_XS",
                    "UD-IQ2_S",
                    "UD-IQ2_M",
                    "UD-IQ3_XXS",
                    "UD-IQ3_S",
                    "UD-IQ4_NL",
                    "UD-IQ4_XS",
                    "UD-Q2_K_XL",
                    "UD-Q3_K_XL",
                    "UD-Q4_K_S",
                    "UD-Q4_K_M",
                    "UD-Q4_K_XL",
                    "UD-Q5_K_S",
                    "UD-Q5_K_M",
                    "UD-Q5_K_XL",
                    "UD-Q6_K",
                    "UD-Q6_K_XL",
                    "UD-Q8_K_XL",
                    "Q8_0",
                    "BF16",
                ],
            },
            FormatSpec {
                format: "FP8",
                repository: "unsloth/Qwen4-35B-A3B-FP8",
                selects_variant: false,
                labels: &["FP8"],
            },
            FormatSpec {
                format: "MLX",
                repository: "unsloth/Qwen4-35B-A3B-MLX-4bit",
                selects_variant: false,
                labels: &["MLX-4bit"],
            },
        ],
    },
    FamilySpec {
        family: "Qwen3.8-27B",
        description: "Stärkstes Qwen bei dieser Größe, 256K-Token-Kontext, Text und Bilder.",
        formats: &[
            FormatSpec {
                format: FORMAT_GGUF,
                repository: "unsloth/Qwen3.8-27B-GGUF",
                selects_variant: true,
                labels: &[
                    "UD-IQ1_S",
                    "UD-IQ1_M",
                    "UD-IQ2_XXS",
                    "UD-IQ2_XS",
                    "UD-IQ2_S",
                    "UD-IQ3_XXS",
                    "UD-IQ3_S",
                    "UD-IQ4_XS",
                    "UD-Q2_K_XL",
                    "UD-Q3_K_XL",
                    "UD-Q4_K_S",
                    "UD-Q4_K_M",
                    "UD-Q4_K_XL",
                    "UD-Q5_K_S",
                    "UD-Q5_K_M",
                    "UD-Q5_K_XL",
                    "UD-Q6_K",
                    "UD-Q6_K_L",
                    "UD-Q6_K_M",
                    "UD-Q6_K_XL",
                    "UD-Q8_K_L",
                    "UD-Q8_K_XL",
                    "Q4_0",
                    "Q4_1",
                    "Q8_0",
                    "BF16",
                ],
            },
            FormatSpec {
                format: "NVFP4",
                repository: "unsloth/Qwen3.8-27B-NVFP4",
                selects_variant: false,
                labels: &["NVFP4"],
            },
            FormatSpec {
                format: "FP8",
                repository: "unsloth/Qwen3.8-27B-FP8",
                selects_variant: false,
                labels: &["FP8"],
            },
        ],
    },
    FamilySpec {
        family: "Qwen3.8-Flash-Next",
        description: "Leistungsfähigstes Qwen, 1M-Token-Kontext, Text und Bilder.",
        formats: &[
            FormatSpec {
                format: FORMAT_GGUF,
                repository: "unsloth/Qwen3.8-Flash-Next-GGUF",
                selects_variant: true,
                labels: &[
                    "UD-IQ1_S",
                    "UD-IQ1_M",
                    "UD-IQ2_XS",
                    "UD-IQ3_XXS",
                    "UD-IQ4_XS",
                    "UD-Q2_0",
                    "UD-Q2_K_XL",
                    "UD-Q3_K_XL",
                    "UD-Q4_K_XL",
                    "UD-Q5_K_XL",
                    "UD-Q6_K_XL",
                    "Q8_0",
                    "BF16",
                ],
            },
            FormatSpec {
                format: "FP8",
                repository: "unsloth/Qwen3.8-Flash-Next-FP8",
                selects_variant: false,
                labels: &["FP8"],
            },
        ],
    },
    FamilySpec {
        family: "Qwen3.6-35B-A3B",
        description: "Schneller Allrounder, Text und Bilder.",
        formats: &[
            FormatSpec {
                format: FORMAT_GGUF,
                repository: "unsloth/Qwen3.6-35B-A3B-GGUF",
                selects_variant: true,
                labels: &[
                    "UD-IQ1_M",
                    "UD-IQ2_XXS",
                    "UD-IQ2_M",
                    "UD-IQ3_XXS",
                    "UD-IQ3_S",
                    "UD-IQ4_NL",
                    "UD-IQ4_NL_XL",
                    "UD-IQ4_XS",
                    "UD-Q2_K_XL",
                    "UD-Q3_K_S",
                    "UD-Q3_K_M",
                    "UD-Q3_K_XL",
                    "UD-Q4_K_S",
                    "UD-Q4_K_M",
                    "UD-Q4_K_XL",
                    "UD-Q5_K_S",
                    "UD-Q5_K_M",
                    "UD-Q5_K_XL",
                    "UD-Q6_K",
                    "UD-Q6_K_XL",
                    "UD-Q8_K_XL",
                    "Q8_0",
                    "MXFP4_MOE",
                    "BF16",
                ],
            },
            FormatSpec {
                format: "NVFP4",
                repository: "unsloth/Qwen3.6-35B-A3B-NVFP4",
                selects_variant: false,
                labels: &["NVFP4"],
            },
            FormatSpec {
                format: "MLX",
                repository: "unsloth/Qwen3.6-35B-A3B-UD-MLX-3bit",
                selects_variant: false,
                labels: &["UD-MLX-3bit"],
            },
            FormatSpec {
                format: "MLX",
                repository: "unsloth/Qwen3.6-35B-A3B-UD-MLX-4bit",
                selects_variant: false,
                labels: &["UD-MLX-4bit"],
            },
            FormatSpec {
                format: "MLX",
                repository: "unsloth/Qwen3.6-35B-A3B-MLX-8bit",
                selects_variant: false,
                labels: &["MLX-8bit"],
            },
        ],
    },
    FamilySpec {
        family: "Qwen3.5-122B-A10B",
        description: "Großes Qwen-MoE, Text und Bilder.",
        formats: &[
            FormatSpec {
                format: FORMAT_GGUF,
                repository: "unsloth/Qwen3.5-122B-A10B-GGUF",
                selects_variant: true,
                labels: &[
                    "UD-IQ1_M",
                    "UD-IQ2_XXS",
                    "UD-IQ2_M",
                    "UD-IQ3_XXS",
                    "UD-IQ3_S",
                    "UD-IQ4_NL",
                    "UD-IQ4_XS",
                    "UD-Q2_K_XL",
                    "UD-Q3_K_XL",
                    "UD-Q4_K_XL",
                    "UD-Q5_K_XL",
                    "UD-Q6_K_XL",
                    "UD-Q8_K_XL",
                    "Q3_K_S",
                    "Q3_K_M",
                    "Q4_K_S",
                    "Q4_K_M",
                    "Q5_K_S",
                    "Q5_K_M",
                    "Q6_K",
                    "Q8_0",
                    "MXFP4_MOE",
                    "BF16",
                ],
            },
            FormatSpec {
                format: "NVFP4",
                repository: "unsloth/Qwen3.5-122B-A10B-NVFP4",
                selects_variant: false,
                labels: &["NVFP4"],
            },
        ],
    },
    FamilySpec {
        family: "Ornith-1.5-122B",
        description: "Fine-tune von Qwen3.5-122B-A10B, Text und Bilder.",
        formats: &[FormatSpec {
            format: FORMAT_GGUF,
            repository: "unsloth/Ornith-1.5-122B-GGUF",
            selects_variant: true,
            labels: &[
                "UD-IQ1_M",
                "UD-IQ2_XXS",
                "UD-IQ3_XXS",
                "UD-Q2_K_XL",
                "UD-Q3_K_XL",
                "UD-Q4_K_XL",
                "UD-Q5_K_XL",
                "UD-Q6_K_XL",
                "Q8_0",
                "BF16",
            ],
        }],
    },
    FamilySpec {
        family: "Mistral-5-Nano",
        description: "NemoChonk-Nano-95B-A7B, 1M-Token-Kontext, Text und Bilder.",
        formats: &[FormatSpec {
            format: FORMAT_GGUF,
            repository: "unsloth/NemoChonk-Nano-95B-A7B-Preview-GGUF",
            selects_variant: true,
            labels: &[
                "UD-IQ2_XXS",
                "UD-IQ3_XXS",
                "UD-Q2_K_XL",
                "UD-Q3_K_XL",
                "UD-Q4_K_XL",
                "UD-Q8_K_XL",
            ],
        }],
    },
    FamilySpec {
        family: "Inkling-2-Mini",
        description: "Agentischer Allrounder, Text und Bilder.",
        formats: &[FormatSpec {
            format: FORMAT_GGUF,
            repository: "unsloth/Inkling-2-Mini-GGUF",
            selects_variant: true,
            labels: &[
                "UD-IQ1_S",
                "UD-IQ1_M",
                "UD-IQ2_XXS",
                "UD-IQ3_XXS",
                "UD-IQ4_XS",
                "UD-Q2_K_XL",
                "UD-Q3_K_XL",
                "UD-Q4_K_M",
                "UD-Q4_K_XL",
                "UD-Q8_K_XL",
            ],
        }],
    },
    FamilySpec {
        family: "Flint",
        description: "Text-Modell mit 256K-Token-Kontext.",
        formats: &[FormatSpec {
            format: FORMAT_GGUF,
            repository: "unsloth/flint-GGUF",
            selects_variant: true,
            labels: &[
                "UD-IQ1_M",
                "UD-IQ2_XXS",
                "UD-IQ3_XXS",
                "UD-Q2_K_XL",
                "UD-Q3_K_XL",
                "UD-Q4_K_XL",
                "UD-Q5_K_XL",
                "UD-Q6_K_XL",
                "Q8_0",
                "BF16",
            ],
        }],
    },
    FamilySpec {
        family: "Flint v1.1",
        description: "Flint in Version 1.1, Text-Modell.",
        formats: &[FormatSpec {
            format: FORMAT_GGUF,
            repository: "unsloth/flint-v1.1-GGUF",
            selects_variant: true,
            labels: &[
                "UD-IQ1_M",
                "UD-IQ2_XXS",
                "UD-IQ3_XXS",
                "UD-Q2_K_XL",
                "UD-Q3_K_XL",
                "UD-Q4_K_XL",
                "UD-Q5_K_XL",
                "UD-Q6_K_XL",
                "Q8_0",
                "BF16",
            ],
        }],
    },
    FamilySpec {
        family: "Muse-Glimmer-1.5-30B",
        description: "1M-Token-Kontext, Text, Bilder und Video.",
        formats: &[FormatSpec {
            format: FORMAT_GGUF,
            repository: "unsloth/Muse-Glimmer-1.5-30B-GGUF",
            selects_variant: true,
            labels: &[
                "UD-IQ2_XXS",
                "UD-IQ2_XS",
                "UD-IQ2_M",
                "UD-IQ3_XXS",
                "UD-IQ3_M",
                "UD-IQ4_XS",
                "UD-Q2_K_XL",
                "UD-Q3_K_XL",
                "UD-Q4_K_XL",
                "UD-Q5_K_M",
                "UD-Q5_K_L",
                "UD-Q5_K_XL",
                "UD-Q6_K_XL",
                "Q8_0",
                "NVFP4",
                "BF16",
            ],
        }],
    },
];

fn variant_kind(format: &str, label: &str) -> &'static str {
    if format != FORMAT_GGUF {
        return match format {
            "FP8" => "FP8",
            "NVFP4" => "NVFP4",
            "MLX" => "MLX",
            _ => "Other",
        };
    }
    if label.starts_with("UD-") {
        "Unsloth Dynamic"
    } else if label.starts_with("MXFP4") {
        "MXFP4"
    } else if label.starts_with("NVFP4") {
        "NVFP4"
    } else if label == "BF16" || label == "F16" {
        "16-Bit"
    } else {
        "Standard"
    }
}

fn kind_rank(kind: &str) -> usize {
    match kind {
        "Unsloth Dynamic" => 0,
        "Standard" => 1,
        "MXFP4" => 2,
        "NVFP4" => 3,
        "FP8" => 4,
        "MLX" => 5,
        "16-Bit" => 6,
        _ => 7,
    }
}

fn build_format(family: &FamilySpec, spec: &FormatSpec) -> ModelFormat {
    let mut variants: Vec<ModelVariant> = spec
        .labels
        .iter()
        .map(|label| {
            let kind = variant_kind(spec.format, label).to_string();
            let hugging_face_id = if spec.selects_variant {
                format!("{}:{label}", spec.repository)
            } else {
                spec.repository.to_string()
            };
            ModelVariant {
                label: (*label).to_string(),
                kind,
                hugging_face_id,
                name: format!("{} · {}", family.family, label),
                description: format!(
                    "{} · {} {} — {}",
                    family.family, spec.format, label, family.description
                ),
            }
        })
        .collect();
    // Stable sort keeps the declared (size-ascending) order within each kind.
    variants.sort_by_key(|variant| kind_rank(&variant.kind));
    ModelFormat {
        format: spec.format.to_string(),
        repository: spec.repository.to_string(),
        variants,
    }
}

pub fn curated_families() -> Vec<ModelFamily> {
    SPECS
        .iter()
        .map(|family| ModelFamily {
            family: family.family.to_string(),
            description: family.description.to_string(),
            formats: family
                .formats
                .iter()
                .map(|spec| build_format(family, spec))
                .collect(),
        })
        .collect()
}

pub fn curated_variants() -> Vec<ModelVariant> {
    curated_families()
        .into_iter()
        .flat_map(|family| family.formats)
        .flat_map(|format| format.variants)
        .collect()
}

pub fn preset_by_hugging_face_id(hugging_face_id: &str) -> Option<ModelVariant> {
    curated_variants()
        .into_iter()
        .find(|variant| variant.hugging_face_id == hugging_face_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_have_unique_ids_and_names() {
        let variants = curated_variants();
        assert!(!variants.is_empty());
        let mut ids = std::collections::HashSet::new();
        let mut names = std::collections::HashSet::new();
        for variant in variants {
            assert!(
                ids.insert(variant.hugging_face_id.clone()),
                "duplicate id {}",
                variant.hugging_face_id
            );
            assert!(
                names.insert(variant.name.clone()),
                "duplicate name {}",
                variant.name
            );
        }
    }

    #[test]
    fn variants_are_grouped_and_ordered_by_kind() {
        for family in curated_families() {
            for format in family.formats {
                let ranks: Vec<usize> = format
                    .variants
                    .iter()
                    .map(|variant| kind_rank(&variant.kind))
                    .collect();
                assert!(
                    ranks.windows(2).all(|pair| pair[0] <= pair[1]),
                    "{} {} variants not ordered by kind",
                    family.family,
                    format.format
                );
            }
        }
    }

    #[test]
    fn every_family_exposes_gguf_variants() {
        for family in curated_families() {
            assert!(
                family
                    .formats
                    .iter()
                    .any(|format| format.format == FORMAT_GGUF),
                "{} has no GGUF format",
                family.family
            );
        }
    }
}
