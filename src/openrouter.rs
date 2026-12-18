use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::{Client, StatusCode, redirect};
use serde::Deserialize;
use serde_json::json;
use std::{env, path::Path, time::Duration};

const API_KEY: &str = "OPENROUTER_API_KEY";

pub struct Config {
    key: String,
    pub model: String,
}

impl Config {
    pub fn load(path: &Path, model_var: &str, default_model: &str) -> Result<Self> {
        Self::load_from(
            path,
            model_var,
            default_model,
            env::var(API_KEY).ok(),
            env::var(model_var).ok(),
        )
    }

    fn load_from(
        path: &Path,
        model_var: &str,
        default_model: &str,
        key: Option<String>,
        model: Option<String>,
    ) -> Result<Self> {
        let [key, model] = fill_settings(path, [(API_KEY, key), (model_var, model)])?;
        let key = key
            .filter(|key| !key.trim().is_empty())
            .with_context(|| format!("Set {API_KEY} in the environment or {}", path.display()))?;
        let model = model
            .filter(|model| !model.trim().is_empty())
            .unwrap_or_else(|| default_model.to_owned());
        Ok(Self { key, model })
    }
}

pub fn setting(path: &Path, name: &str) -> Result<Option<String>> {
    let [value] = fill_settings(path, [(name, env::var(name).ok())])?;
    Ok(value)
}

fn fill_settings<const N: usize>(
    path: &Path,
    mut settings: [(&str, Option<String>); N],
) -> Result<[Option<String>; N]> {
    if settings.iter().any(|(_, value)| value.is_none()) {
        match dotenvy::from_path_iter(path) {
            Ok(vars) => {
                for var in vars {
                    // A dotenv parse error can include a line containing the API key.
                    let (name, value) =
                        var.map_err(|_| anyhow!("Could not parse {}", path.display()))?;
                    if let Some((_, slot)) = settings
                        .iter_mut()
                        .find(|(key, slot)| *key == name && slot.is_none())
                    {
                        *slot = Some(value);
                    }
                }
            }
            Err(err) if err.not_found() => {}
            Err(err) => {
                return Err(err).with_context(|| format!("Could not read {}", path.display()));
            }
        }
    }
    Ok(settings.map(|(_, value)| value))
}

pub fn client(timeout: Duration) -> Result<Client> {
    Ok(Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        .redirect(redirect::Policy::none())
        .build()?)
}

pub async fn complete_json(
    client: &Client,
    config: &Config,
    prompt: &str,
    input: &str,
    output_budgets: &[u32],
) -> Result<String> {
    complete_with(output_budgets, async |max_tokens| {
        request_completion(client, config, prompt, input, max_tokens).await
    })
    .await
}

async fn request_completion(
    client: &Client,
    config: &Config,
    prompt: &str,
    input: &str,
    max_tokens: u32,
) -> Result<Completion> {
    let response = client
        .post("https://openrouter.ai/api/v1/chat/completions")
        .bearer_auth(&config.key)
        .json(&json!({
            "model": config.model,
            "messages": [
                {"role": "system", "content": prompt},
                {"role": "user", "content": input},
            ],
            "max_tokens": max_tokens,
            "response_format": {"type": "json_object"},
            "provider": {"require_parameters": true},
        }))
        .send()
        .await
        .map_err(|err| {
            if err.is_timeout() {
                anyhow!("OpenRouter request timed out")
            } else {
                anyhow!("OpenRouter request failed")
            }
        })?;
    match response.status() {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            bail!("OpenRouter rejected the API key or model access")
        }
        StatusCode::PAYMENT_REQUIRED => bail!("OpenRouter reported insufficient credits"),
        StatusCode::TOO_MANY_REQUESTS => bail!("OpenRouter rate limit reached; try again later"),
        status => ensure!(status.is_success(), "OpenRouter returned HTTP {status}"),
    }
    response
        .json()
        .await
        .map_err(|_| anyhow!("Invalid response from OpenRouter"))
}

async fn complete_with(
    output_budgets: &[u32],
    mut request: impl AsyncFnMut(u32) -> Result<Completion>,
) -> Result<String> {
    for &budget in output_budgets {
        let completion = request(budget).await?;
        ensure!(
            completion.error.is_none(),
            "OpenRouter's model provider reported an error"
        );
        let choice = completion
            .choices
            .into_iter()
            .next()
            .context("OpenRouter did not return a completion")?;
        match choice.finish_reason.as_deref() {
            Some("stop") => {
                return choice
                    .message
                    .and_then(|message| message.content)
                    .filter(|content| !content.trim().is_empty())
                    .context("OpenRouter returned no text");
            }
            // Discard the partial JSON and retry only this batch with more output room.
            Some("length") => continue,
            Some("content_filter") => bail!("OpenRouter's model provider filtered the completion"),
            Some("error") => bail!("OpenRouter's model provider reported an error"),
            Some("tool_calls" | "function_call") => {
                bail!("OpenRouter returned an unexpected tool call")
            }
            _ => bail!("OpenRouter returned an unknown completion status"),
        }
    }
    bail!("OpenRouter hit the output limit even after a retry")
}

#[derive(Deserialize)]
struct Completion {
    #[serde(default)]
    choices: Vec<CompletionChoice>,
    error: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct CompletionChoice {
    finish_reason: Option<String>,
    message: Option<CompletionMessage>,
}

#[derive(Deserialize)]
struct CompletionMessage {
    content: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const MODEL_VAR: &str = "PAPERBOY_TAG_MODEL";
    const DEFAULT: &str = "default-model";
    const BUDGETS: [u32; 2] = [2048, 4096];

    #[test]
    fn reads_config_file_and_prefers_environment_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".env");
        fs::write(
            &path,
            "OPENROUTER_API_KEY=file-key\nPAPERBOY_TAG_MODEL=file-model\n",
        )
        .unwrap();

        let config = Config::load_from(&path, MODEL_VAR, DEFAULT, None, None).unwrap();
        assert_eq!(config.key, "file-key");
        assert_eq!(config.model, "file-model");

        let config = Config::load_from(
            &path,
            MODEL_VAR,
            DEFAULT,
            Some("env-key".to_owned()),
            Some("env-model".to_owned()),
        )
        .unwrap();
        assert_eq!(config.key, "env-key");
        assert_eq!(config.model, "env-model");
    }

    #[test]
    fn config_file_is_optional_and_errors_do_not_expose_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".env");
        let config =
            Config::load_from(&path, MODEL_VAR, DEFAULT, Some("env-key".to_owned()), None).unwrap();
        assert_eq!(config.model, DEFAULT);

        let error = Config::load_from(&path, MODEL_VAR, DEFAULT, None, None)
            .err()
            .unwrap();
        assert!(error.to_string().contains(&*path.to_string_lossy()));

        fs::write(&path, "OPENROUTER_API_KEY='fake-secret\n").unwrap();
        let error = Config::load_from(&path, MODEL_VAR, DEFAULT, None, None)
            .err()
            .unwrap();
        assert!(error.to_string().contains("Could not parse"));
        assert!(!format!("{error:#}").contains("fake-secret"));
    }

    fn completion(reason: &str, text: &str) -> Completion {
        serde_json::from_value(json!({"choices": [{
            "finish_reason": reason,
            "message": {"content": text},
        }]}))
        .unwrap()
    }

    #[test]
    fn retries_truncated_completions_once_with_more_output_room() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut budgets = Vec::new();
        let result = runtime
            .block_on(complete_with(&BUDGETS, async |budget| {
                budgets.push(budget);
                Ok(if budgets.len() == 1 {
                    completion("length", r#"{"articles":["#)
                } else {
                    completion("stop", "complete response")
                })
            }))
            .unwrap();
        assert_eq!(budgets, BUDGETS);
        assert_eq!(result, "complete response");

        let error = runtime
            .block_on(complete_with(&BUDGETS, async |_| {
                Ok(completion("length", "partial"))
            }))
            .unwrap_err();
        assert!(error.to_string().contains("output limit"));
    }

    #[test]
    fn reports_provider_filtering_without_retrying() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut requests = 0;
        let error = runtime
            .block_on(complete_with(&BUDGETS, async |_| {
                requests += 1;
                Ok(completion("content_filter", ""))
            }))
            .unwrap_err();
        assert_eq!(requests, 1);
        assert!(error.to_string().contains("filtered the completion"));
    }
}
