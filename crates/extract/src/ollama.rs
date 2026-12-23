//! Local LLM extraction via Ollama's `/api/chat` with JSON-schema output.

use crate::{ExtractConfig, Extraction};
use aode_domain::{RawItem, CATEGORIES};
use anyhow::{bail, Context, Result};
use serde_json::json;
use std::time::Duration;

/// Bump when the prompt or schema changes (invalidates the cache key).
pub const PROMPT_VERSION: &str = "1";

const SYSTEM: &str = "You extract product-opportunity evidence from a user's post. \
Answer ONLY with JSON matching the schema. \
is_pain_point: true only if the author (or people they describe) has a concrete problem with a task, tool or workflow that software could solve. \
False for announcements, self-promotion, praise, news, jokes, job posts or generic opinions. \
quote: copy the single most relevant sentence VERBATIM from the post. \
pain_statement: one neutral sentence naming the problem (no product names). \
intensity: 1 mild annoyance .. 5 severe/blocking. \
recurring: the problem happens repeatedly. \
willing_to_pay: author explicitly says they would pay or already pays to solve it; price_usd only if a number is stated. \
workaround_sentiment: none | painful (current workaround is manual/costly) | works_fine (current workaround is described as adequate). \
existing_tools: product names mentioned as current or tried solutions. \
complexity: any of regulated, hardware, integrations, data_heavy that a solution would require. \
Use null when unknown.";

pub struct Ollama {
    client: reqwest::Client,
    url: String,
    model: String,
    max_chars: usize,
}

pub fn schema() -> serde_json::Value {
    json!({
        "type": "object",
        "properties": {
            "is_pain_point": {"type": "boolean"},
            "pain_statement": {"type": "string"},
            "quote": {"type": "string"},
            "intensity": {"type": "integer", "minimum": 1, "maximum": 5},
            "recurring": {"type": "boolean"},
            "willing_to_pay": {"type": "boolean"},
            "price_usd": {"type": ["number", "null"]},
            "workaround": {"type": ["string", "null"]},
            "workaround_sentiment": {"type": "string", "enum": ["none", "painful", "works_fine"]},
            "hours_lost_per_week": {"type": ["number", "null"]},
            "money_spent_usd_per_month": {"type": ["number", "null"]},
            "existing_tools": {"type": "array", "items": {"type": "string"}},
            "category": {"type": "string", "enum": CATEGORIES},
            "complexity": {"type": "array", "items": {"type": "string", "enum": ["regulated", "hardware", "integrations", "data_heavy"]}}
        },
        "required": ["is_pain_point", "pain_statement", "quote", "intensity", "recurring", "willing_to_pay",
                     "workaround_sentiment", "existing_tools", "category", "complexity"]
    })
}

impl Ollama {
    /// Connect and verify the model is installed.
    pub async fn connect(cfg: &ExtractConfig) -> Result<Ollama> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(cfg.request_timeout_secs))
            .build()?;
        let tags: serde_json::Value = client
            .get(format!("{}/api/tags", cfg.ollama_url))
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .context("ollama not reachable")?
            .json()
            .await?;
        let installed = tags["models"]
            .as_array()
            .map(|a| a.iter().any(|m| m["name"].as_str() == Some(&cfg.model) || m["model"].as_str() == Some(&cfg.model)))
            .unwrap_or(false);
        if !installed {
            bail!("model {} not installed in ollama (run: ollama pull {})", cfg.model, cfg.model);
        }
        Ok(Ollama { client, url: cfg.ollama_url.clone(), model: cfg.model.clone(), max_chars: cfg.max_input_chars })
    }

    pub fn extractor_id(&self) -> String {
        format!("ollama:{}@{PROMPT_VERSION}", self.model)
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    /// Generic structured chat call returning parsed JSON.
    pub async fn chat_json(&self, system: &str, user: &str, schema: &serde_json::Value, max_tokens: u32) -> Result<serde_json::Value> {
        let body = json!({
            "model": self.model,
            "stream": false,
            "format": schema,
            "keep_alive": "30m",
            "options": {"temperature": 0, "seed": 7, "num_ctx": 2048, "num_predict": max_tokens},
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": user}
            ]
        });
        let resp = self
            .client
            .post(format!("{}/api/chat", self.url))
            .json(&body)
            .send()
            .await
            .context("ollama chat request")?;
        if !resp.status().is_success() {
            bail!("ollama HTTP {}: {}", resp.status(), resp.text().await.unwrap_or_default());
        }
        let v: serde_json::Value = resp.json().await?;
        let content = v["message"]["content"].as_str().context("ollama: no message content")?;
        serde_json::from_str(content).with_context(|| format!("ollama returned non-JSON: {}", content.chars().take(200).collect::<String>()))
    }

    pub async fn extract(&self, item: &RawItem) -> Result<Extraction> {
        let text: String = item.full_text().chars().take(self.max_chars).collect();
        let user = format!("Source: {} ({})\n---\n{}", item.platform.label(), item.channel, text);
        let v = self.chat_json(SYSTEM, &user, &schema(), 350).await?;
        let ex: Extraction = serde_json::from_value(v).context("ollama output did not match schema")?;
        Ok(ex)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_matches_extraction_struct() {
        // A schema-conformant object must deserialize into Extraction.
        let v = json!({
            "is_pain_point": true, "pain_statement": "p", "quote": "q", "intensity": 3, "recurring": false,
            "willing_to_pay": true, "price_usd": 10.0, "workaround": null, "workaround_sentiment": "none",
            "hours_lost_per_week": null, "money_spent_usd_per_month": null, "existing_tools": ["X"],
            "category": "productivity", "complexity": []
        });
        let ex: Extraction = serde_json::from_value(v).unwrap();
        assert_eq!(ex.price_usd, Some(10.0));
        let props = schema()["properties"].as_object().unwrap().len();
        assert_eq!(props, 14);
    }
}
