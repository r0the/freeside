use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPreset {
    pub hugging_face_id: String,
    pub name: String,
    pub aliases: Vec<String>,
    pub description: String,
}

pub fn curated_models() -> Vec<ModelPreset> {
    vec![
        ModelPreset {
            hugging_face_id: "unsloth/Qwen4-35B-A3B-GGUF:UD-Q4_K_XL".into(),
            name: "Qwen4 35B A3B · UD Q4_K_XL".into(),
            aliases: vec!["qwen4-35b".into(), "qwen4-q4-xl".into()],
            description: "Large Qwen4 model with UD-Q4_K_XL quantization".into(),
        },
        ModelPreset {
            hugging_face_id: "unsloth/Qwen3.8-27B-GGUF:UD-Q4_K_M".into(),
            name: "Qwen3.8 27B · UD Q4_K_M".into(),
            aliases: vec!["qwen3.8-27b".into(), "qwen3.8-q4".into()],
            description: "Qwen3.8 model with UD-Q4_K_M quantization".into(),
        },
    ]
}

pub fn preset_by_hugging_face_id(hugging_face_id: &str) -> Option<ModelPreset> {
    curated_models()
        .into_iter()
        .find(|preset| preset.hugging_face_id == hugging_face_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_have_unique_ids_and_aliases() {
        let presets = curated_models();
        assert!(!presets.is_empty());
        let mut ids = std::collections::HashSet::new();
        let mut aliases = std::collections::HashSet::new();
        for preset in presets {
            assert!(ids.insert(preset.hugging_face_id));
            for alias in preset.aliases {
                assert!(aliases.insert(alias));
            }
        }
    }
}
