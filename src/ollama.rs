use crate::config::AtrophyConfig;
use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

const CANDIDATE_TOOLS: &[(&str, &str)] = &[
    ("rg", "search text"),
    ("fd", "find files"),
    ("jq", "parse JSON"),
    ("yq", "parse YAML"),
    ("git", ""),
    ("gh", "GitHub CLI"),
    ("kubectl", "Kubernetes"),
    ("docker", "Docker"),
    ("curl", "HTTP"),
    ("fzf", "fuzzy finder"),
];

fn detect_available_tools() -> Vec<String> {
    let path_var = env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<PathBuf> = env::split_paths(&path_var).collect();

    CANDIDATE_TOOLS
        .iter()
        .filter_map(|(tool, desc)| {
            let exe = format!("{tool}.exe");
            let found = dirs.iter().any(|dir| dir.join(&exe).is_file());
            if !found {
                return None;
            }
            if desc.is_empty() {
                Some((*tool).to_string())
            } else {
                Some(format!("{tool} ({desc})"))
            }
        })
        .collect()
}

#[derive(Serialize)]
struct ChatRequest {
    model: String,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    think: Option<bool>,
    options: ChatOptions,
    messages: Vec<ChatMessage>,
}

#[derive(Serialize)]
struct ChatOptions {
    temperature: f32,
    num_predict: i32,
}

#[derive(Serialize, Deserialize)]
struct ChatMessage {
    role: String,
    content: String,
}

#[derive(Deserialize)]
struct ChatResponse {
    message: Option<ChatMessage>,
    error: Option<String>,
}

fn collect_directory_context(max_files: usize) -> (String, String) {
    let cwd = env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| ".".to_string());

    let mut entries = Vec::new();
    if let Ok(read_dir) = fs::read_dir(&cwd) {
        for entry in read_dir.flatten().take(max_files) {
            let name = entry.file_name().to_string_lossy().to_string();
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if is_dir {
                entries.push(format!("[DIR] {name}"));
            } else {
                entries.push(name);
            }
        }
    }

    let files = if entries.is_empty() {
        "(empty directory)".to_string()
    } else {
        entries.join(", ")
    };

    (cwd, files)
}

pub fn clean_generated_command(raw: &str) -> String {
    let mut text = raw.trim().to_string();

    // Strip <think>...</think> blocks if present
    while let Some(start) = text.find("<think>") {
        if let Some(end_rel) = text[start..].find("</think>") {
            let end = start + end_rel + "</think>".len();
            text.replace_range(start..end, "");
        } else {
            text.truncate(start);
            break;
        }
    }
    text = text.trim().to_string();

    // Extract code inside markdown fences if the model wrapped its output
    if let Some(fence_start) = text.find("```") {
        let after_start = &text[fence_start + 3..];
        if let Some(newline_pos) = after_start.find('\n') {
            let code_start = &after_start[newline_pos + 1..];
            if let Some(fence_end) = code_start.find("```") {
                text = code_start[..fence_end].trim().to_string();
            } else {
                // Unclosed fence (e.g. output truncated at num_predict)
                text = code_start.trim().to_string();
            }
        }
    }

    // Strip wrapping inline backticks
    if text.starts_with('`') && text.ends_with('`') && text.len() >= 2 {
        text = text.trim_matches('`').trim().to_string();
    }

    // Prefer the first non-empty, non-comment line; fall back to first non-empty line
    let mut first_non_empty: Option<&str> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if first_non_empty.is_none() {
            first_non_empty = Some(trimmed);
        }
        if !trimmed.starts_with('#') {
            return trimmed.to_string();
        }
    }

    first_non_empty.unwrap_or_default().to_string()
}

pub fn translate_to_command(query: &str, cfg: &AtrophyConfig) -> Result<String, String> {
    let (cwd, files) = collect_directory_context(cfg.max_context_files);

    let system_prompt = "\
You are Atrophy, a concise Windows PowerShell 7 command translator.
Convert the user's short spoken request (any language, may contain speech-to-text typos) into a single, accurate, ready-to-run PowerShell command.

Rules:
1. Output ONLY the raw PowerShell command on a single line.
2. NEVER output markdown, code fences, explanations, or quotes around the command.
3. Use idiomatic PowerShell 7 cmdlets or installed CLI tools from \"Available tools\" when better suited.
4. If the user refers to a file (e.g., \"the YAML file\", \"the config\"), match the exact filename from the current directory listing when available.
5. Keep the command short, safe, and directly executable.";

    let tools = detect_available_tools();
    let tools_line = if tools.is_empty() {
        String::new()
    } else {
        format!("Available tools: {}\n", tools.join(", "))
    };

    let user_prompt = format!(
        "Current directory: {cwd}\nFiles in directory: {files}\n{tools_line}Request: {query}"
    );

    let make_request = |think_opt: Option<bool>| ChatRequest {
        model: cfg.model.clone(),
        stream: false,
        think: think_opt,
        options: ChatOptions {
            temperature: 0.1,
            num_predict: if think_opt == Some(true) { -1 } else { 256 },
        },
        messages: vec![
            ChatMessage {
                role: "system".to_string(),
                content: system_prompt.to_string(),
            },
            ChatMessage {
                role: "user".to_string(),
                content: user_prompt.clone(),
            },
        ],
    };

    let endpoint = format!("{}/api/chat", cfg.ollama_url.trim_end_matches('/'));
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(cfg.timeout_seconds))
        .build();

    let mut response = agent.post(&endpoint).send_json(make_request(Some(cfg.think)));

    // Models without thinking support (e.g., qwen2.5-coder) reject the `think` field with HTTP 400
    if let Err(ureq::Error::Status(400, resp)) = response {
        let body = resp.into_string().unwrap_or_default();
        if body.to_lowercase().contains("think") {
            response = agent.post(&endpoint).send_json(make_request(None));
        } else {
            if let Ok(parsed) = serde_json::from_str::<ChatResponse>(&body) {
                if let Some(err) = parsed.error {
                    return Err(format!("Ollama: {err}"));
                }
            }
            return Err("Ollama HTTP 400".to_string());
        }
    }

    match response {
        Ok(resp) => {
            let parsed: ChatResponse = resp
                .into_json()
                .map_err(|e| format!("Invalid response from Ollama: {e}"))?;
            if let Some(err) = parsed.error {
                return Err(format!("Ollama: {err}"));
            }
            let raw = parsed
                .message
                .map(|m| m.content)
                .unwrap_or_default();
            let cmd = clean_generated_command(&raw);
            if cmd.is_empty() {
                Err("Ollama returned an empty command.".to_string())
            } else {
                Ok(cmd)
            }
        }
        Err(ureq::Error::Status(code, resp)) => {
            let body = resp.into_string().unwrap_or_default();
            if let Ok(parsed) = serde_json::from_str::<ChatResponse>(&body) {
                if let Some(err) = parsed.error {
                    return Err(format!("Ollama: {err}"));
                }
            }
            Err(format!("Ollama HTTP {code}"))
        }
        Err(ureq::Error::Transport(err)) => {
            let msg = err.to_string();
            if msg.contains("refused") || msg.contains("Connect") || msg.contains("10061") {
                Err(format!(
                    "Ollama unreachable at {} — is Ollama running?",
                    cfg.ollama_url
                ))
            } else {
                Err(format!("Connection error to Ollama: {msg}"))
            }
        }
    }
}

pub fn check_ollama_reachable(cfg: &AtrophyConfig) -> bool {
    let endpoint = format!("{}/api/tags", cfg.ollama_url.trim_end_matches('/'));
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(2))
        .build();
    agent.get(&endpoint).call().is_ok()
}

#[cfg(test)]
mod tests {
    use super::clean_generated_command;

    #[test]
    fn strips_think_and_fences() {
        let raw = "<think>let me think</think>\n```powershell\nGet-ChildItem\n```";
        assert_eq!(clean_generated_command(raw), "Get-ChildItem");
    }

    #[test]
    fn strips_inline_backticks() {
        assert_eq!(
            clean_generated_command("`(Select-String -Path 'a.yaml' -Pattern 'Config').Count`"),
            "(Select-String -Path 'a.yaml' -Pattern 'Config').Count"
        );
    }

    #[test]
    fn handles_unclosed_code_fence() {
        let raw = "```powershell\nGet-ChildItem -Recurse";
        assert_eq!(clean_generated_command(raw), "Get-ChildItem -Recurse");
    }

    #[test]
    fn skips_leading_comment_line_in_fence() {
        let raw = "```powershell\n# List files in folder\nGet-ChildItem\n```";
        assert_eq!(clean_generated_command(raw), "Get-ChildItem");
    }

    #[test]
    fn preserves_internal_powershell_backticks() {
        let raw = r#"Write-Output "line1`nline2""#;
        assert_eq!(clean_generated_command(raw), r#"Write-Output "line1`nline2""#);
    }
}
