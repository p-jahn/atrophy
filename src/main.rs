mod config;
mod init;
mod ollama;
mod ui;

use clap::{Parser, Subcommand, ValueEnum};
use config::AtrophyConfig;
use std::io::{self, Write};
use std::process::{self, Command};
use ui::{LineOutcome, SpinnerOutcome, CYAN, GRAY, GREEN, RED, RESET, VIOLET, WHITE};

#[derive(Parser, Debug)]
#[command(
    name = "atrophy",
    version,
    about = "Minimal inline AI command overlay for Windows Terminal & PowerShell (Ollama)",
    after_help = "PowerShell wrapper commands (via 'athy' / 'atrophy'):\n  athy                 One-shot inline prompt -> AI translates -> Enter to run\n  athy loop            Keep translating commands until Esc/Ctrl+C\n  athy start           Enable session badge & Alt+A hotkey in this terminal\n  athy stop            Disable session badge & hotkey\n  athy status          Check session state, model, and Ollama connectivity\n  athy config [OPTS]   Update persistent config (~/.atrophy.json)"
)]
struct Cli {
    #[command(subcommand)]
    subcommand: Option<Subcommands>,

    /// Optional direct text query (skips the inline prompt)
    #[arg(trailing_var_arg = true)]
    query: Vec<String>,

    /// Override Ollama model for this invocation (e.g. qwen3.5:9b)
    #[arg(short, long)]
    model: Option<String>,

    /// Override Ollama base URL
    #[arg(long)]
    url: Option<String>,

    /// Enable or disable model thinking mode for this invocation
    #[arg(long)]
    think: Option<bool>,

    /// Print the generated command without confirming or executing it
    #[arg(long)]
    dry_run: bool,

    /// Print the generated command directly to stdout (for PSReadLine hotkey injection)
    #[arg(long)]
    prompt_only: bool,

    /// Execute the confirmed command directly via pwsh (standalone mode)
    #[arg(long)]
    exec: bool,
}

#[derive(ValueEnum, Clone, Debug)]
enum ShellKind {
    Powershell,
}

#[derive(Subcommand, Debug)]
enum Subcommands {
    /// Print shell integration script (e.g. `atrophy init powershell`)
    Init {
        /// Target shell
        shell: ShellKind,
    },
    /// Check configuration and Ollama connectivity
    Status,
    /// Update persistent configuration (~/.atrophy.json)
    Config {
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        url: Option<String>,
        #[arg(long)]
        hotkey: Option<String>,
        #[arg(long)]
        timeout: Option<u64>,
        #[arg(long)]
        think: Option<bool>,
    },
}

fn main() {
    let cli = Cli::parse();

    if let Some(sub) = cli.subcommand {
        match sub {
            Subcommands::Init { shell } => {
                match shell {
                    ShellKind::Powershell => print!("{}", init::powershell_init_script()),
                }
                return;
            }
            Subcommands::Status => {
                let mut cfg = AtrophyConfig::load();
                if let Some(m) = cli.model {
                    cfg.model = m;
                }
                if let Some(u) = cli.url {
                    cfg.ollama_url = u;
                }
                if let Some(t) = cli.think {
                    cfg.think = t;
                }

                let reachable = ollama::check_ollama_reachable(&cfg);
                let status = if reachable {
                    format!("{GREEN}reachable{RESET}")
                } else {
                    format!("{RED}unreachable{RESET}")
                };
                eprintln!("  {VIOLET}Atrophy Status{RESET}");
                eprintln!("  Ollama : {status} ({})", cfg.ollama_url);
                eprintln!("  Model  : {}", cfg.model);
                eprintln!("  Think  : {}", if cfg.think { "on" } else { "off" });
                eprintln!("  Hotkey : {}", cfg.hotkey);
                return;
            }
            Subcommands::Config {
                model,
                url,
                hotkey,
                timeout,
                think,
            } => {
                if timeout == Some(0) {
                    eprintln!("  {RED}✗ Timeout must be at least 1 second.{RESET}");
                    process::exit(1);
                }

                // Load directly from disk without env/flag overlays so temporary overrides
                // (e.g. `athy start -m ...`) are never accidentally persisted, and corrupt
                // config files are never silently overwritten.
                let mut cfg = match AtrophyConfig::load_file() {
                    Ok(c) => c,
                    Err(e) => {
                        eprintln!("  {RED}✗ {e}{RESET}");
                        process::exit(1);
                    }
                };

                if let Some(m) = model {
                    cfg.model = m;
                }
                if let Some(u) = url {
                    cfg.ollama_url = u;
                }
                if let Some(h) = hotkey {
                    cfg.hotkey = h;
                }
                if let Some(t) = timeout {
                    cfg.timeout_seconds = t;
                }
                if let Some(th) = think {
                    cfg.think = th;
                }
                match cfg.save() {
                    Ok(path) => {
                        eprintln!(
                            "  {GREEN}✓{RESET} Saved to {} (model: {}, think: {})",
                            path.display(),
                            cfg.model,
                            if cfg.think { "on" } else { "off" }
                        );
                    }
                    Err(e) => {
                        eprintln!("  {RED}✗ {e}{RESET}");
                        process::exit(1);
                    }
                }
                return;
            }
        }
    }

    let mut cfg = AtrophyConfig::load();
    if let Some(m) = cli.model {
        cfg.model = m;
    }
    if let Some(u) = cli.url {
        cfg.ollama_url = u;
    }
    if let Some(t) = cli.think {
        cfg.think = t;
    }

    // Step 1: Get spoken/typed query
    let direct_query = cli.query.join(" ").trim().to_string();
    let query = if !direct_query.is_empty() {
        direct_query
    } else {
        let prompt = format!("  {CYAN}●{RESET} {VIOLET}atrophy{RESET} {GRAY}›{RESET} ");
        // Visible width of "  ● atrophy › " = 14
        match ui::read_inline(
            &prompt,
            14,
            "",
            Some("Name your request... (Enter = send, Esc = cancel)"),
            None,
            WHITE,
            true,
        ) {
            Ok(LineOutcome::Submitted(text)) => {
                let trimmed = text.trim().to_string();
                if trimmed.is_empty() {
                    process::exit(2);
                }
                trimmed
            }
            Ok(LineOutcome::Cancelled) => {
                process::exit(2);
            }
            Err(e) => {
                eprintln!("  {RED}✗ Input error: {e}{RESET}");
                process::exit(1);
            }
        }
    };

    // Step 2: Call Ollama with live inline thinking spinner
    let cfg_clone = cfg.clone();
    let query_clone = query.clone();
    let generated = match ui::run_with_spinner(move || {
        ollama::translate_to_command(&query_clone, &cfg_clone)
    }) {
        Ok(SpinnerOutcome::Done(Ok(cmd))) => cmd,
        Ok(SpinnerOutcome::Done(Err(err))) => {
            eprintln!("  {RED}✗ {err}{RESET}");
            process::exit(1);
        }
        Ok(SpinnerOutcome::Cancelled) => {
            process::exit(2);
        }
        Err(e) => {
            eprintln!("  {RED}✗ Terminal error: {e}{RESET}");
            process::exit(1);
        }
    };

    if cli.dry_run {
        eprintln!("  {GREEN}❯{RESET} {WHITE}{generated}{RESET}");
        return;
    }

    // Prompt-only mode: print generated command directly to stdout for PSReadLine injection
    if cli.prompt_only {
        println!("{generated}");
        return;
    }

    // Step 3: Present generated command inline for user review & Enter confirmation
    let confirm_prompt = format!("  {GREEN}❯{RESET} ");
    // Visible width of "  ❯ " = 4
    let final_cmd = match ui::read_inline(
        &confirm_prompt,
        4,
        &generated,
        None,
        Some("Enter = run · Esc = cancel · Arrows/Backspace = edit"),
        WHITE,
        false,
    ) {
        Ok(LineOutcome::Submitted(text)) => {
            let trimmed = text.trim().to_string();
            if trimmed.is_empty() {
                process::exit(2);
            }
            eprintln!();
            trimmed
        }
        Ok(LineOutcome::Cancelled) => {
            process::exit(2);
        }
        Err(e) => {
            eprintln!("  {RED}✗ Input error: {e}{RESET}");
            process::exit(1);
        }
    };

    if cli.exec {
        let status = Command::new("pwsh")
            .args(["-NoProfile", "-Command", &final_cmd])
            .status();
        match status {
            Ok(s) => process::exit(s.code().unwrap_or(0)),
            Err(e) => {
                eprintln!("  {RED}✗ Failed to start pwsh: {e}{RESET}");
                process::exit(1);
            }
        }
    }

    // Default: emit confirmed command to stdout so the PowerShell wrapper executes it in the live session
    let mut stdout = io::stdout();
    let _ = writeln!(stdout, "{final_cmd}");
}

#[cfg(test)]
mod tests {
    use super::Cli;
    use clap::Parser;

    #[test]
    fn double_dash_treats_flags_and_subcommands_as_query() {
        let cli = Cli::try_parse_from(["atrophy", "--prompt-only", "--", "--help"]).unwrap();
        assert!(cli.prompt_only);
        assert!(cli.subcommand.is_none());
        assert_eq!(cli.query, vec!["--help"]);

        let cli = Cli::try_parse_from(["atrophy", "--prompt-only", "--", "status"]).unwrap();
        assert!(cli.prompt_only);
        assert!(cli.subcommand.is_none());
        assert_eq!(cli.query, vec!["status"]);
    }
}
