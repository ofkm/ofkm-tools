use std::collections::HashSet;
use std::fs;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use dialoguer::{theme::ColorfulTheme, Confirm};
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use walkdir::WalkDir;

/// Top-level CLI entry for the ofkm-tools binary.
#[derive(Parser, Debug)]
#[command(name = "ofkm-tools", version, about = "OFKM developer utilities")]
struct Cli {
    /// Primary command group.
    #[command(subcommand)]
    command: Commands,
}

/// Supported top-level command groups.
#[derive(Subcommand, Debug)]
enum Commands {
    /// Internationalization tools.
    I18n {
        /// I18n subcommands.
        #[command(subcommand)]
        command: I18nCommand,
    },
}

/// I18n-specific commands.
#[derive(Subcommand, Debug)]
enum I18nCommand {
    /// Detect and optionally remove unused i18n keys.
    Unused(I18nUnusedArgs),
}

/// Command-line arguments for `i18n unused`.
#[derive(Args, Debug, Clone)]
struct I18nUnusedArgs {
    /// Optional path to a JSON config file
    #[arg(short, long)]
    config: Option<PathBuf>,

    /// Locale key to load (ex: en)
    #[arg(long)]
    locale: Option<String>,

    /// Directory containing locale JSON files
    #[arg(long)]
    messages_dir: Option<PathBuf>,

    /// Source directory to scan
    #[arg(long)]
    src_dir: Option<PathBuf>,

    /// Directory to ignore while scanning
    #[arg(long)]
    ignore_dir: Option<PathBuf>,

    /// Remove unused keys from the locale file
    #[arg(long, num_args = 0..=1, default_missing_value = "true")]
    remove: Option<bool>,

    /// Prompt interactively for actions
    #[arg(long, num_args = 0..=1, default_missing_value = "true")]
    interactive: Option<bool>,

    /// File extensions to include (comma-separated, ex: .js,.ts,.svelte)
    #[arg(long, value_delimiter = ',')]
    allowed_exts: Option<Vec<String>>,

    /// Keys to exclude from unused detection (comma-separated)
    #[arg(long, value_delimiter = ',')]
    exclude_keys: Option<Vec<String>>,

    /// Key prefixes to ignore (comma-separated, ex: _comment,_meta)
    #[arg(long, value_delimiter = ',')]
    ignore_prefixes: Option<Vec<String>>,

    /// Regex used to capture translation keys
    #[arg(long)]
    key_regex: Option<String>,

    /// Strip comments before scanning
    #[arg(long, num_args = 0..=1, default_missing_value = "true")]
    strip_comments: Option<bool>,
}

/// Root config file layout for `ofkm-tools.json`.
#[derive(Debug, Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
struct ConfigFile {
    /// i18n section.
    i18n: Option<I18nConfig>,
}

/// i18n config section.
#[derive(Debug, Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
struct I18nConfig {
    /// Settings for `i18n unused`.
    unused: Option<I18nUnusedConfig>,
}

/// Config options for `i18n unused`.
#[derive(Debug, Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
struct I18nUnusedConfig {
    /// Locale key to load (ex: en).
    locale: Option<String>,
    /// Directory containing locale JSON files.
    messages_dir: Option<String>,
    /// Source directory to scan.
    src_dir: Option<String>,
    /// Directory to ignore while scanning.
    ignore_dir: Option<String>,
    /// Remove unused keys from the locale file.
    remove: Option<bool>,
    /// Prompt interactively for actions.
    interactive: Option<bool>,
    /// File extensions to include (ex: .js, .ts, .svelte).
    allowed_exts: Option<Vec<String>>,
    /// Keys to exclude from unused detection.
    exclude_keys: Option<Vec<String>>,
    /// Key prefixes to ignore (ex: _comment).
    ignore_prefixes: Option<Vec<String>>,
    /// Regex used to capture translation keys.
    key_regex: Option<String>,
    /// Strip comments before scanning.
    strip_comments: Option<bool>,
}

/// Fully resolved, ready-to-run configuration.
#[derive(Debug, Clone)]
struct ResolvedConfig {
    /// Resolved locale key.
    locale: String,
    /// Absolute path to the messages directory.
    messages_dir: PathBuf,
    /// Absolute path to the source directory.
    src_dir: PathBuf,
    /// Optional absolute path to ignore while scanning.
    ignore_dir: Option<PathBuf>,
    /// Whether to remove unused keys.
    remove: bool,
    /// Whether to prompt interactively.
    interactive: bool,
    /// Allowed file extensions for scanning.
    allowed_exts: HashSet<String>,
    /// Exact keys to exclude.
    exclude_keys: HashSet<String>,
    /// Key prefixes to ignore.
    ignore_prefixes: Vec<String>,
    /// Regex used to find translation keys.
    key_regex: String,
    /// Whether to strip comments before scanning.
    strip_comments: bool,
}

/// CLI entry point. Dispatches to the requested subcommand.
fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::I18n { command } => match command {
            I18nCommand::Unused(args) => {
                let cfg = load_config(&args)?;
                run(cfg)
            }
        },
    }
}

/// Executes the `i18n unused` workflow using the resolved configuration.
fn run(cfg: ResolvedConfig) -> Result<()> {
    if !cfg.messages_dir.exists() {
        bail!(
            "Messages directory not found: {}",
            cfg.messages_dir.display()
        );
    }
    if !cfg.src_dir.exists() {
        bail!("Source directory not found: {}", cfg.src_dir.display());
    }

    let locale_path = cfg.messages_dir.join(format!("{}.json", cfg.locale));
    if !locale_path.exists() {
        bail!("Locale file not found: {}", locale_path.display());
    }

    let raw = fs::read_to_string(&locale_path)
        .with_context(|| format!("Failed to read locale file: {}", locale_path.display()))?;
    let mut locale_json: Value = serde_json::from_str(&raw)
        .with_context(|| format!("Failed to parse JSON: {}", locale_path.display()))?;

    let mut all_keys = Vec::new();
    collect_keys(&locale_json, "", &mut all_keys);
    let mut translation_keys: Vec<String> = all_keys
        .into_iter()
        .filter(|key| !cfg.exclude_keys.contains(key))
        .filter(|key| !has_ignored_prefix(key, &cfg.ignore_prefixes))
        .collect();
    translation_keys.sort();

    let regex = Regex::new(&cfg.key_regex)
        .with_context(|| format!("Invalid keyRegex: {}", cfg.key_regex))?;
    if regex.captures_len() < 2 {
        bail!("keyRegex must include a capture group for the key.");
    }

    let used = scan_used_keys(&cfg, &regex)?;
    let mut unused: Vec<String> = translation_keys
        .into_iter()
        .filter(|key| !used.contains(key))
        .collect();
    unused.sort();

    println!("<<<==========================================================>>>");
    println!("Unused translations in: {}", locale_path.display());
    println!("Unused translations count: {}", unused.len());
    let has_unused = !unused.is_empty();
    if has_unused {
        for key in &unused {
            println!("- {key}");
        }
    } else {
        println!("No unused translations found.");
    }

    if has_unused {
        let mut remove = cfg.remove;
        if !remove && cfg.interactive && std::io::stdin().is_terminal() {
            remove = Confirm::with_theme(&ColorfulTheme::default())
                .with_prompt("Remove unused keys from the locale file?")
                .default(false)
                .interact()?;
        }

        if !remove {
            println!("Tip: run with --remove or --interactive to remove unused keys.");
        } else {
            let unused_set: HashSet<String> = unused.into_iter().collect();
            remove_unused_keys(&mut locale_json, &unused_set);
            write_pretty_json(&locale_path, &locale_json)?;
            println!("Removed {} unused translation(s).", unused_set.len());
        }
    }

    Ok(())
}

/// Loads config from JSON + CLI, then resolves defaults and paths.
fn load_config(cli: &I18nUnusedArgs) -> Result<ResolvedConfig> {
    let base = std::env::current_dir().context("Failed to read current directory")?;
    let config_path = resolve_config_path(cli);
    let config_file = match config_path {
        Some(ref path) if path.exists() => load_config_file(path)?,
        Some(ref path) => {
            bail!("Config file not found: {}", path.display());
        }
        None => ConfigFile::default(),
    };

    let i18n_unused_config = config_file
        .i18n
        .as_ref()
        .and_then(|i18n| i18n.unused.as_ref())
        .cloned()
        .unwrap_or_default();

    let locale = cli
        .locale
        .clone()
        .or(i18n_unused_config.locale)
        .unwrap_or_else(|| "en".to_string());

    let messages_dir = cli
        .messages_dir
        .clone()
        .or_else(|| i18n_unused_config.messages_dir.as_ref().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("frontend/messages"));
    let messages_dir = resolve_path(&base, &messages_dir);

    let src_dir = cli
        .src_dir
        .clone()
        .or_else(|| i18n_unused_config.src_dir.as_ref().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("frontend/src"));
    let src_dir = resolve_path(&base, &src_dir);

    let ignore_dir = resolve_optional_path(
        &base,
        cli.ignore_dir.as_ref().map(|p| p.as_path()),
        i18n_unused_config.ignore_dir.as_deref(),
    );

    let remove = resolve_bool(cli.remove, i18n_unused_config.remove, false);
    let interactive = resolve_bool(cli.interactive, i18n_unused_config.interactive, false);
    let strip_comments = resolve_bool(cli.strip_comments, i18n_unused_config.strip_comments, true);

    let allowed_exts = resolve_list(
        cli.allowed_exts.clone(),
        i18n_unused_config.allowed_exts,
        vec![".js".to_string(), ".ts".to_string(), ".svelte".to_string()],
    );
    let allowed_exts: HashSet<String> = allowed_exts
        .into_iter()
        .map(normalize_ext)
        .filter(|ext| !ext.is_empty())
        .collect();

    let exclude_keys = resolve_list(
        cli.exclude_keys.clone(),
        i18n_unused_config.exclude_keys,
        vec!["_comment".to_string(), "$schema".to_string()],
    );
    let exclude_keys: HashSet<String> = exclude_keys.into_iter().collect();

    let ignore_prefixes = resolve_list(
        cli.ignore_prefixes.clone(),
        i18n_unused_config.ignore_prefixes,
        Vec::new(),
    );
    let ignore_prefixes: Vec<String> = ignore_prefixes
        .into_iter()
        .map(|prefix| prefix.trim().to_string())
        .filter(|prefix| !prefix.is_empty())
        .collect();

    let key_regex = cli
        .key_regex
        .clone()
        .or(i18n_unused_config.key_regex)
        .unwrap_or_else(|| {
            r"\bm(?:\?\.|\.)\s*([a-zA-Z_][a-zA-Z0-9_]*(?:\s*\.\s*[a-zA-Z_][a-zA-Z0-9_]*)*)\s*(?:\(|\?\.\s*\()"
                .to_string()
        });

    Ok(ResolvedConfig {
        locale,
        messages_dir,
        src_dir,
        ignore_dir,
        remove,
        interactive,
        allowed_exts,
        exclude_keys,
        ignore_prefixes,
        key_regex,
        strip_comments,
    })
}

/// Determines which config file path to use.
fn resolve_config_path(cli: &I18nUnusedArgs) -> Option<PathBuf> {
    if let Some(path) = &cli.config {
        return Some(path.clone());
    }
    let default = PathBuf::from("ofkm-tools.json");
    if default.exists() {
        Some(default)
    } else {
        None
    }
}

/// Reads and parses the JSON config file.
fn load_config_file(path: &Path) -> Result<ConfigFile> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("Failed to read config file: {}", path.display()))?;
    let config: ConfigFile = serde_json::from_str(&raw)
        .with_context(|| format!("Failed to parse config JSON: {}", path.display()))?;
    Ok(config)
}

/// Resolves a path relative to the repo root when needed.
fn resolve_path(base: &Path, path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

/// Resolves an optional path from CLI/config with graceful empty handling.
fn resolve_optional_path(
    base: &Path,
    cli_path: Option<&Path>,
    config_path: Option<&str>,
) -> Option<PathBuf> {
    if let Some(path) = cli_path {
        return Some(resolve_path(base, path));
    }
    if let Some(path) = config_path {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return None;
        }
        return Some(resolve_path(base, trimmed));
    }
    None
}

/// Resolves a boolean from CLI -> config -> default.
fn resolve_bool(cli_value: Option<bool>, config_value: Option<bool>, default: bool) -> bool {
    cli_value.or(config_value).unwrap_or(default)
}

/// Resolves a list from CLI -> config -> default.
fn resolve_list(
    cli_value: Option<Vec<String>>,
    config_value: Option<Vec<String>>,
    default_value: Vec<String>,
) -> Vec<String> {
    cli_value.or(config_value).unwrap_or(default_value)
}

/// Normalizes a file extension to a leading-dot lowercase format.
fn normalize_ext(ext: String) -> String {
    let trimmed = ext.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lowered = trimmed.to_lowercase();
    if lowered.starts_with('.') {
        lowered
    } else {
        format!(".{lowered}")
    }
}

/// Collects dot-notation translation keys from a JSON object.
fn collect_keys(value: &Value, prefix: &str, acc: &mut Vec<String>) {
    let Value::Object(map) = value else { return };
    for (key, child) in map {
        let next = if prefix.is_empty() {
            key.to_string()
        } else {
            format!("{prefix}.{key}")
        };
        if matches!(child, Value::Object(_)) {
            collect_keys(child, &next, acc);
        } else {
            acc.push(next);
        }
    }
}

/// Scans source files for translation key usage.
fn scan_used_keys(cfg: &ResolvedConfig, regex: &Regex) -> Result<HashSet<String>> {
    let mut used = HashSet::new();
    let walker = WalkDir::new(&cfg.src_dir)
        .follow_links(true)
        .into_iter()
        .filter_entry(|entry| !should_ignore(entry.path(), cfg.ignore_dir.as_deref()));

    for entry in walker {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if !has_allowed_ext(path, &cfg.allowed_exts) {
            continue;
        }
        let raw = fs::read_to_string(path)
            .with_context(|| format!("Failed to read source file: {}", path.display()))?;
        let text = if cfg.strip_comments {
            strip_comments(&raw)
        } else {
            raw
        };
        for captures in regex.captures_iter(&text) {
            if let Some(key_match) = captures.get(1) {
                let key = normalize_key(key_match.as_str());
                if !key.is_empty() {
                    used.insert(key);
                }
            }
        }
    }

    Ok(used)
}

/// Returns true if `path` is within the ignored directory.
fn should_ignore(path: &Path, ignore_dir: Option<&Path>) -> bool {
    if let Some(ignore) = ignore_dir {
        return path == ignore || path.starts_with(ignore);
    }
    false
}

/// Checks if a path has an allowed extension.
fn has_allowed_ext(path: &Path, allowed: &HashSet<String>) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let ext = format!(".{}", ext.to_lowercase());
    allowed.contains(&ext)
}

/// Removes line and block comments from a text buffer.
fn strip_comments(text: &str) -> String {
    let mut skip_block = false;
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        if skip_block {
            if trimmed.contains("*/") {
                skip_block = false;
            }
            continue;
        }
        if trimmed.starts_with("/*") {
            if !trimmed.contains("*/") {
                skip_block = true;
            }
            continue;
        }
        if trimmed.starts_with("*/") {
            skip_block = false;
            continue;
        }
        if trimmed.starts_with("//") || trimmed.starts_with("<!--") {
            continue;
        }
        out.push(line);
    }
    out.join("\n")
}

/// Normalizes a raw key capture into dot notation.
fn normalize_key(raw: &str) -> String {
    raw.split('.')
        .map(|segment| segment.trim())
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>()
        .join(".")
}

/// Returns true when the key starts with any ignored prefix.
fn has_ignored_prefix(key: &str, prefixes: &[String]) -> bool {
    prefixes.iter().any(|prefix| key.starts_with(prefix))
}

/// Removes unused keys from the JSON document and prunes empty objects.
fn remove_unused_keys(value: &mut Value, unused: &HashSet<String>) {
    let mut keys: Vec<&String> = unused.iter().collect();
    keys.sort();
    for key in keys {
        let parts: Vec<&str> = key.split('.').collect();
        remove_path(value, &parts);
    }
}

/// Recursively removes a dotted key path. Returns true if the object is now empty.
fn remove_path(value: &mut Value, parts: &[&str]) -> bool {
    if parts.is_empty() {
        return false;
    }
    let Value::Object(map) = value else {
        return false;
    };
    if parts.len() == 1 {
        map.remove(parts[0]);
        return map.is_empty();
    }
    if let Some(child) = map.get_mut(parts[0]) {
        let remove_child = remove_path(child, &parts[1..]);
        if remove_child {
            map.remove(parts[0]);
        }
    }
    map.is_empty()
}

/// Writes pretty JSON using tabs to match previous behavior.
fn write_pretty_json(path: &Path, value: &Value) -> Result<()> {
    use serde::Serialize;
    use serde_json::ser::PrettyFormatter;
    use serde_json::Serializer;

    let mut buf = Vec::new();
    let formatter = PrettyFormatter::with_indent(b"\t");
    let mut serializer = Serializer::with_formatter(&mut buf, formatter);
    value
        .serialize(&mut serializer)
        .context("Failed to serialize JSON")?;
    let mut output = String::from_utf8(buf).context("Failed to encode JSON output")?;
    output.push('\n');
    fs::write(path, output)
        .with_context(|| format!("Failed to write locale file: {}", path.display()))?;
    Ok(())
}
