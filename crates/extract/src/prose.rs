//! LLM-written prose for top opportunities (summary, MVP scope, validation
//! steps). Prose only – never numbers that feed the score.

use crate::ollama::Ollama;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Narrative {
    pub title: String,
    pub summary: String,
    pub mvp_scope: Vec<String>,
    pub validation_steps: Vec<String>,
    /// "ollama:<model>" or "template".
    pub author: String,
}

const SYSTEM: &str = "You are a pragmatic product strategist. Given a cluster of user complaints \
and a transparent score breakdown, write a short opportunity brief as JSON. \
title: a 3-7 word product-opportunity name. summary: 2 sentences, plain, no hype; mention the main \
disconfirming signal if any. mvp_scope: 3-5 concrete features for a 4-week MVP. validation_steps: \
3-5 cheap experiments to validate demand before building. Do not invent statistics.";

fn schema() -> serde_json::Value {
    json!({
        "type": "object",
        "properties": {
            "title": {"type": "string"},
            "summary": {"type": "string"},
            "mvp_scope": {"type": "array", "items": {"type": "string"}},
            "validation_steps": {"type": "array", "items": {"type": "string"}}
        },
        "required": ["title", "summary", "mvp_scope", "validation_steps"]
    })
}

pub async fn write_narrative(llm: &Ollama, brief: &str) -> Result<Narrative> {
    let v = llm.chat_json(SYSTEM, brief, &schema(), 450).await?;
    let mut n: Narrative = serde_json::from_value(v)?;
    n.mvp_scope.retain(|s| !s.trim().is_empty());
    n.validation_steps.retain(|s| !s.trim().is_empty());
    n.mvp_scope.truncate(6);
    n.validation_steps.truncate(6);
    n.author = format!("ollama:{}", llm.model());
    Ok(n)
}
