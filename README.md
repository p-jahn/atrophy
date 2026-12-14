# Atrophy

> [!NOTE]
> This is just a small, unserious experiment 🙂

A minimal, native Rust AI overlay for **Windows Terminal & PowerShell**, backed by local **Ollama** for translating short natural-language requests into PowerShell commands (via typing or any voice-to-text tool).

- **Single binary:** Pure Rust (`atrophy.exe`) with built-in shell integration (`atrophy init powershell`).
- **Opt-in only:** Start `athy` (or `atrophy`) explicitly when you need it — never intercepts your terminal by default.
- **Native terminal look:** Subtle inline prompt (`● atrophy › `) inside your regular PowerShell session instead of a fullscreen TUI.
- **Visible thinking state:** Inline spinner (`⠋ atrophy thinking...`) while Ollama translates your request.
- **Full control:** The generated PowerShell command appears inline and editable (`❯ ...`) — you review and press `Enter` yourself (or `Esc` to cancel).

---

## Install

### 1. Install
```powershell
cargo install --git ssh://git@github.com/p-jahn/atrophy.git
```

### 2. Add one line to your PowerShell `$PROFILE`
```powershell
Invoke-Expression (& atrophy init powershell | Out-String)
```

---

## Usage

### One-shot request (default)
```powershell
athy      # Short alias (or: atrophy)
```
1. An inline prompt appears: `● atrophy › Name your request... (Enter = send, Esc = cancel)`
2. Enter or dictate your request (e.g. *"list this folder"* or *"read the YAML file and count occurrences of Config"*) and press `Enter`.
3. `⠋ atrophy thinking...` animates briefly while Ollama translates.
4. The generated command appears editable (`❯ Get-ChildItem`) — press `Enter` to run it (or `Esc` to cancel).

### Continuous loop
```powershell
athy loop
```
Repeats the inline prompt for back-to-back requests until you press `Esc` or `Ctrl+C`.

### Session mode (optional per-terminal hotkey)
```powershell
athy start   # Adds a subtle ● atrophy prompt badge and Alt+A hotkey
athy stop    # Removes the badge and hotkey
```
In session mode, pressing `Alt+A` opens the inline prompt (or translates the text already on your command line) and injects the generated command directly into your live PowerShell prompt.

### Status, Help & Configuration
```powershell
athy --help
athy status
athy config --model qwen2.5-coder:7b --think false
```
Configuration is stored in `~/.atrophy.json`.

---

## Examples

Real inputs (mixed English and German, including speech-to-text typos) and the exact commands generated with `qwen2.5-coder:7b` (warm in VRAM on an **AMD Radeon RX 7800 XT, 16 GB**):

| Request | Generated Command | Time |
| :--- | :--- | ---: |
| `List this folder` | `Get-ChildItem` | 175 ms |
| `Wechsel in den Testsordner` | `Set-Location -Path tests` | 173 ms |
| `Show me which container image is in the Kubernetes YAML` | `yq e '.spec.template.spec.containers[0].image' k8s-deployment.yaml` | 334 ms |
| `Liste alle Kubernetes Bots auf im Namespace Dev` | `kubectl get pods -n dev` | 173 ms |
| `Show the last 5 git commits` | `git log -n 5` | 175 ms |
| `Zeige mir alle laufenden Docker Container` | `docker ps` | 91 ms |

---

## Tested Models

| Model | Notes |
| :--- | :--- |
| **`qwen2.5-coder:7b`** *(recommended)* | Best results overall — accurate PowerShell syntax, ~0.2s warm latency, low GPU load. |
| `qwen3.5:9b` | Needs `--think true` for reliable PowerShell pipelines, which makes responses slow (~20–30s) under heavy GPU load. |
| `qwen3.5:4b` | Fast, but frequently hallucinates properties and syntax on non-trivial PowerShell commands. |

---

## Tests

Requires [psmux](https://github.com/marlocarlo/psmux) and a local Ollama instance:

```powershell
pwsh -NoProfile -File .\tests\e2e-psmux.ps1
```
