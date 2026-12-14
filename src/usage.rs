use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::env;
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GroupKind {
    #[serde(rename = "gemini")]
    Gemini,
    #[serde(rename = "claude_gpt")]
    ClaudeGpt,
}

impl GroupKind {
    pub fn other(self) -> Self {
        match self {
            Self::Gemini => Self::ClaudeGpt,
            Self::ClaudeGpt => Self::Gemini,
        }
    }

    pub fn menu_label(self) -> &'static str {
        match self {
            Self::Gemini => "Gemini",
            Self::ClaudeGpt => "Claude && GPT",
        }
    }
}

#[derive(Clone, Debug)]
pub struct UsageWindow {
    pub remaining_fraction: f64,
    pub reset_unix: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct UsageGroup {
    pub five_hour: UsageWindow,
    pub weekly: UsageWindow,
}

#[derive(Clone, Debug)]
pub struct UsageSnapshot {
    pub gemini: UsageGroup,
    pub claude_gpt: UsageGroup,
}

impl UsageSnapshot {
    pub fn group(&self, kind: GroupKind) -> &UsageGroup {
        match kind {
            GroupKind::Gemini => &self.gemini,
            GroupKind::ClaudeGpt => &self.claude_gpt,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SharedUsageState {
    pub snapshot: Option<UsageSnapshot>,
    pub loading: bool,
    pub error: Option<String>,
    pub revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MockScenario {
    Mixed,
    Normal,
    Warning,
    Critical,
}

impl MockScenario {
    pub fn parse(value: &str) -> Self {
        match value.to_ascii_lowercase().as_str() {
            "normal" => Self::Normal,
            "warning" | "warn" | "amber" => Self::Warning,
            "critical" | "low" | "red" => Self::Critical,
            _ => Self::Mixed,
        }
    }
}

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default()
}

pub fn mock_snapshot(scenario: MockScenario) -> UsageSnapshot {
    let now = unix_now();
    let (g5, gw, c5, cw) = match scenario {
        MockScenario::Mixed => (0.75, 0.32, 0.12, 0.63),
        MockScenario::Normal => (0.82, 0.91, 0.76, 0.88),
        MockScenario::Warning => (0.42, 0.28, 0.35, 0.47),
        MockScenario::Critical => (0.12, 0.08, 0.18, 0.05),
    };

    UsageSnapshot {
        gemini: UsageGroup {
            five_hour: UsageWindow {
                remaining_fraction: g5,
                reset_unix: Some(now + 28 * 60),
            },
            weekly: UsageWindow {
                remaining_fraction: gw,
                reset_unix: Some(now + (6 * 24 * 60 + 19 * 60) * 60),
            },
        },
        claude_gpt: UsageGroup {
            five_hour: UsageWindow {
                remaining_fraction: c5,
                reset_unix: Some(now + 41 * 60),
            },
            weekly: UsageWindow {
                remaining_fraction: cw,
                reset_unix: Some(now + (4 * 24 * 60 + 7 * 60) * 60),
            },
        },
    }
}

fn first_json_object(raw: &str) -> &str {
    let start = raw.find('{').unwrap_or(0);
    let end = raw.rfind('}').map(|index| index + 1).unwrap_or(raw.len());
    if start < end {
        &raw[start..end]
    } else {
        raw.trim()
    }
}

fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        _ => String::new(),
    }
}

fn field<'a>(object: &'a Value, names: &[&str]) -> Option<&'a Value> {
    let map = object.as_object()?;
    for name in names {
        if let Some(value) = map.get(*name) {
            return Some(value);
        }
    }
    None
}

fn numeric_field(object: &Value, names: &[&str]) -> Option<f64> {
    let value = field(object, names)?;
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().trim_end_matches('%').parse::<f64>().ok(),
        _ => None,
    }
}

fn child_values<'a>(object: &'a Value, names: &[&str]) -> Vec<&'a Value> {
    for name in names {
        if let Some(value) = field(object, &[*name]) {
            if let Some(array) = value.as_array() {
                return array.iter().collect();
            }
            if let Some(map) = value.as_object() {
                return map.values().collect();
            }
        }
    }
    Vec::new()
}

fn normalize_fraction(value: f64) -> Option<f64> {
    if !value.is_finite() {
        return None;
    }
    let fraction = if value > 1.0 { value / 100.0 } else { value };
    if (-0.000001..=1.000001).contains(&fraction) {
        Some(fraction.clamp(0.0, 1.0))
    } else {
        None
    }
}

fn concatenated_identity(object: &Value) -> String {
    let mut parts = Vec::new();
    for key in [
        "id", "name", "label", "title", "group", "window", "kind", "type", "cadence",
    ] {
        if let Some(value) = field(object, &[key]) {
            parts.push(value_text(value));
        }
    }
    parts.join(" ").to_ascii_lowercase()
}

fn classify_group(object: &Value) -> Option<GroupKind> {
    let identity = concatenated_identity(object);
    if identity.contains("gemini") {
        Some(GroupKind::Gemini)
    } else if identity.contains("claude")
        || identity.contains("gpt")
        || identity.contains("3p")
        || identity.contains("third")
    {
        Some(GroupKind::ClaudeGpt)
    } else {
        None
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BucketKind {
    FiveHour,
    Weekly,
}

fn classify_bucket(object: &Value) -> Option<BucketKind> {
    let identity = concatenated_identity(object).replace(['_', '-'], " ");
    if identity.contains("weekly")
        || identity.contains("week")
        || identity.contains("7d")
        || identity.contains("seven")
    {
        Some(BucketKind::Weekly)
    } else if identity.contains("5h")
        || identity.contains("5 h")
        || identity.contains("five")
        || identity.contains("session")
        || identity.contains("hour")
    {
        Some(BucketKind::FiveHour)
    } else {
        None
    }
}

fn parse_reset_value(object: &Value) -> Option<i64> {
    let value = field(
        object,
        &[
            "reset_time",
            "resetTime",
            "reset_at",
            "resetAt",
            "reset",
            "resets_at",
        ],
    )?;
    parse_reset_time(&value_text(value))
}

fn parse_bucket(object: &Value) -> Option<(BucketKind, UsageWindow)> {
    let kind = classify_bucket(object)?;
    let remaining = numeric_field(
        object,
        &[
            "remaining_fraction",
            "remainingFraction",
            "fraction_remaining",
            "fractionRemaining",
            "remaining",
            "remaining_percent",
            "remainingPercent",
            "percent_left",
            "percentLeft",
        ],
    )
    .and_then(normalize_fraction)?;

    Some((
        kind,
        UsageWindow {
            remaining_fraction: remaining,
            reset_unix: parse_reset_value(object),
        },
    ))
}

fn parse_group(object: &Value) -> Option<UsageGroup> {
    let mut five_hour = None;
    let mut weekly = None;

    for bucket in child_values(object, &["buckets", "windows", "limits", "quota_windows"]) {
        if let Some((kind, window)) = parse_bucket(bucket) {
            match kind {
                BucketKind::FiveHour => five_hour = Some(window),
                BucketKind::Weekly => weekly = Some(window),
            }
        }
    }

    Some(UsageGroup {
        five_hour: five_hour?,
        weekly: weekly?,
    })
}

fn usage_envelope_error(root: &Value) -> Option<String> {
    if let Some(error) = root.get("error").and_then(Value::as_str) {
        if !error.trim().is_empty() {
            return Some(format!("agy reported an error: {error}"));
        }
    }

    if let Some(status) = root.get("status").and_then(Value::as_str) {
        if !status.eq_ignore_ascii_case("success") {
            return Some(format!("agy returned status {status}"));
        }
    }

    None
}

pub fn parse_usage_json(raw: &str) -> Result<UsageSnapshot, String> {
    let json_text = first_json_object(raw);
    let root: Value = serde_json::from_str(json_text)
        .map_err(|error| format!("invalid JSON from agy: {error}"))?;

    if let Some(error) = usage_envelope_error(&root) {
        return Err(error);
    }

    let num_turns = root
        .get("num_turns")
        .and_then(Value::as_u64)
        .ok_or_else(|| "refusing agy response without num_turns=0".to_string())?;
    if num_turns != 0 {
        return Err(format!(
            "refusing agy response with num_turns={num_turns}; expected a read-only usage command"
        ));
    }

    if let Some(total_tokens) = root.pointer("/usage/total_tokens").and_then(Value::as_u64) {
        if total_tokens != 0 {
            return Err(format!(
                "refusing agy response with total_tokens={total_tokens}; expected zero token usage"
            ));
        }
    }

    let command_name = root
        .pointer("/command/name")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing command.name in agy response".to_string())?;
    if command_name != "usage" && command_name != "/usage" {
        return Err(format!(
            "unexpected command.name={command_name}; expected usage"
        ));
    }

    let data = root
        .pointer("/command/data")
        .ok_or_else(|| "missing command.data in agy response".to_string())?;
    let groups = child_values(data, &["groups", "quota_groups", "model_groups"]);
    if groups.is_empty() {
        return Err("command.data contains no quota groups".to_string());
    }

    let mut gemini = None;
    let mut claude_gpt = None;
    for group in groups {
        match classify_group(group) {
            Some(GroupKind::Gemini) => gemini = parse_group(group).or(gemini),
            Some(GroupKind::ClaudeGpt) => claude_gpt = parse_group(group).or(claude_gpt),
            None => {}
        }
    }

    let gemini = gemini.ok_or_else(|| "missing Gemini Models quota group".to_string())?;
    let claude_gpt =
        claude_gpt.ok_or_else(|| "missing Claude and GPT models quota group".to_string())?;

    Ok(UsageSnapshot { gemini, claude_gpt })
}

fn resolve_agy_executable() -> Option<PathBuf> {
    let mut candidates = Vec::new();

    if let Some(local_app_data) = env::var_os("LOCALAPPDATA") {
        candidates.push(
            PathBuf::from(&local_app_data)
                .join("agy")
                .join("bin")
                .join("agy.exe"),
        );
    }
    if let Some(user_profile) = env::var_os("USERPROFILE") {
        candidates.push(
            PathBuf::from(&user_profile)
                .join(".gemini")
                .join("bin")
                .join("agy.exe"),
        );
    }

    if let Some(paths) = env::var_os("PATH") {
        for directory in env::split_paths(&paths) {
            candidates.push(directory.join("agy.exe"));
        }
    }

    candidates.into_iter().find(|path| path.is_file())
}

fn read_pipe<R>(mut pipe: R) -> thread::JoinHandle<Vec<u8>>
where
    R: Read + Send + 'static,
{
    thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = pipe.read_to_end(&mut buffer);
        buffer
    })
}

fn run_command_with_timeout(
    executable: PathBuf,
    args: &[&str],
    timeout: Duration,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<(bool, String, String), String> {
    let mut command = Command::new(executable);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .current_dir(env::temp_dir())
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS: sin consola en absoluto (inmune al bug de Windows Terminal
        // que ignora CREATE_NO_WINDOW). Los pipes de stdout/stderr siguen funcionando.
        const DETACHED_PROCESS: u32 = 0x00000008;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        command.creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW);
    }

    let mut child = command
        .spawn()
        .map_err(|error| format!("failed to start agy: {error}"))?;
    let stdout = read_pipe(child.stdout.take().expect("stdout was piped"));
    let stderr = read_pipe(child.stderr.take().expect("stderr was piped"));
    let started = Instant::now();

    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if cancel
                    .as_ref()
                    .is_some_and(|flag| flag.load(Ordering::SeqCst))
                {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(
                        "agy usage query cancelled because a fullscreen app became active"
                            .to_string(),
                    );
                }
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "agy usage query timed out after {}s",
                        timeout.as_secs()
                    ));
                }
                thread::sleep(Duration::from_millis(75));
            }
            Err(error) => return Err(format!("failed while waiting for agy: {error}")),
        }
    };

    let stdout = String::from_utf8_lossy(&stdout.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&stderr.join().unwrap_or_default()).into_owned();
    Ok((status.success(), stdout, stderr))
}

static AGY_VERSION_SUPPORT: OnceLock<Result<(), String>> = OnceLock::new();

fn parse_agy_version(output: &str) -> Option<(u64, u64, u64)> {
    for token in output.split_whitespace() {
        let Some(start) = token.find(|ch: char| ch.is_ascii_digit()) else {
            continue;
        };
        let candidate = &token[start..];
        let end = candidate
            .find(|ch: char| !(ch.is_ascii_digit() || ch == '.'))
            .unwrap_or(candidate.len());
        let candidate = candidate[..end].trim_matches('.');
        let parts = candidate
            .split('.')
            .filter(|part| !part.is_empty())
            .take(3)
            .map(|part| part.parse::<u64>().ok())
            .collect::<Vec<_>>();
        if parts.len() >= 2 && parts.iter().all(Option::is_some) {
            let major = parts[0]?;
            let minor = parts[1]?;
            let patch = parts.get(2).copied().flatten().unwrap_or(0);
            return Some((major, minor, patch));
        }
    }
    None
}

fn ensure_supported_agy(executable: &PathBuf) -> Result<(), String> {
    AGY_VERSION_SUPPORT
        .get_or_init(|| {
            let (success, stdout, stderr) = match run_command_with_timeout(
                executable.clone(),
                &["--version"],
                Duration::from_secs(8),
                None,
            ) {
                Ok(output) => output,
                Err(error) => return Err(format!("failed to check agy version: {error}")),
            };
            if !success {
                return Err(format!(
                    "agy --version failed: {}",
                    if stderr.trim().is_empty() {
                        stdout.trim()
                    } else {
                        stderr.trim()
                    }
                ));
            }

            let output = format!("{stdout}\n{stderr}");
            let Some(version) = parse_agy_version(&output) else {
                return Err(format!(
                    "could not determine agy version; refusing to run /usage without native print-mode confirmation"
                ));
            };
            if version < (1, 1, 11) {
                return Err(format!(
                    "agy {}.{}.{} is too old; /usage print mode requires agy 1.1.11 or newer",
                    version.0, version.1, version.2
                ));
            }
            Ok(())
        })
        .clone()
}

pub fn fetch_live(
    timeout_seconds: u64,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<(UsageSnapshot, String), String> {
    let executable = resolve_agy_executable().ok_or_else(|| {
        "agy.exe was not found in PATH, %LOCALAPPDATA%\\agy\\bin, or %USERPROFILE%\\.gemini\\bin"
            .to_string()
    })?;

    ensure_supported_agy(&executable)?;

    let timeout = Duration::from_secs(timeout_seconds.clamp(5, 120));
    let (success, stdout, stderr) = run_command_with_timeout(
        executable,
        &["-p", "/usage", "--output-format", "json"],
        timeout,
        cancel,
    )?;
    if !success {
        return Err(format!(
            "agy exited unsuccessfully: {}",
            if stderr.trim().is_empty() {
                stdout.trim()
            } else {
                stderr.trim()
            }
        ));
    }

    match parse_usage_json(&stdout) {
        Ok(snapshot) => Ok((snapshot, stdout)),
        Err(error) => Err(format!("{error}\n--- raw agy output ---\n{stdout}")),
    }
}

pub fn append_usage_debug_log(log_path: &std::path::Path, heading: &str, body: &str) {
    if let Some(parent) = log_path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    if let Ok(metadata) = fs::metadata(log_path) {
        if metadata.len() > 256 * 1024 {
            let _ = fs::write(log_path, b"");
        }
    }

    let mut content = fs::read_to_string(log_path).unwrap_or_default();
    content.push_str(&format!(
        "\n===== {} unix={} =====\n{}\n",
        heading,
        unix_now(),
        body
    ));
    let _ = fs::write(log_path, content);
}

pub fn format_countdown(reset_unix: Option<i64>, now_unix: i64) -> String {
    let Some(reset) = reset_unix else {
        return "--".to_string();
    };
    let remaining = reset - now_unix;
    if remaining <= 0 {
        return "now".to_string();
    }

    let total_minutes = (remaining + 59) / 60;
    let days = total_minutes / (24 * 60);
    let hours = (total_minutes / 60) % 24;
    let minutes = total_minutes % 60;

    if days > 0 {
        if hours > 0 {
            format!("{days}d {hours}h")
        } else {
            format!("{days}d")
        }
    } else if total_minutes >= 60 {
        if minutes > 0 {
            format!("{}h {}m", total_minutes / 60, minutes)
        } else {
            format!("{}h", total_minutes / 60)
        }
    } else {
        format!("{total_minutes}m")
    }
}

fn floor_div(value: i64, divisor: i64) -> i64 {
    let quotient = value / divisor;
    let remainder = value % divisor;
    if remainder != 0 && ((remainder < 0) != (divisor < 0)) {
        quotient - 1
    } else {
        quotient
    }
}

fn days_from_civil(mut year: i64, month: i64, day: i64) -> i64 {
    if month <= 2 {
        year -= 1;
    }
    let era = floor_div(year, 400);
    let year_of_era = year - era * 400;
    let month_shifted = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * month_shifted + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146097 + day_of_era - 719468
}

fn parse_i64_slice(slice: &str) -> Option<i64> {
    slice.parse::<i64>().ok()
}

pub fn parse_reset_time(raw: &str) -> Option<i64> {
    let text = raw.trim();
    if text.is_empty() || text == "null" {
        return None;
    }

    if text.chars().all(|ch| ch.is_ascii_digit() || ch == '.') {
        let number = text.parse::<f64>().ok()?;
        if !number.is_finite() || number <= 0.0 {
            return None;
        }
        if number < 100_000_000_000.0 {
            return Some(number as i64);
        }
        return Some((number / 1000.0) as i64);
    }

    if !text.is_ascii() || text.len() < 19 {
        return None;
    }
    let bytes = text.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || ![b'T', b't', b' '].contains(&bytes[10])
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }

    let year = parse_i64_slice(&text[0..4])?;
    let month = parse_i64_slice(&text[5..7])?;
    let day = parse_i64_slice(&text[8..10])?;
    let hour = parse_i64_slice(&text[11..13])?;
    let minute = parse_i64_slice(&text[14..16])?;
    let second = parse_i64_slice(&text[17..19])?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let tail = &text[19..];
    let mut offset_seconds = 0_i64;
    let mut timezone_index = None;
    for (index, ch) in tail.char_indices() {
        if ch == '+' || ch == '-' {
            timezone_index = Some(index);
            break;
        }
    }

    if let Some(index) = timezone_index {
        let sign = if tail.as_bytes()[index] == b'+' {
            1
        } else {
            -1
        };
        let offset = &tail[index + 1..];
        let (hours, minutes) = if let Some((hours, minutes)) = offset.split_once(':') {
            (
                parse_i64_slice(hours)?,
                parse_i64_slice(minutes.get(0..2).unwrap_or(minutes))?,
            )
        } else if offset.len() >= 4 {
            (
                parse_i64_slice(&offset[0..2])?,
                parse_i64_slice(&offset[2..4])?,
            )
        } else if offset.len() == 2 {
            (parse_i64_slice(offset)?, 0)
        } else {
            (0, 0)
        };
        offset_seconds = sign * (hours * 3600 + minutes * 60);
    }

    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3600 + minute * 60 + second - offset_seconds)
}

pub fn process_names_default() -> Vec<String> {
    vec![
        "antigravity.exe".to_string(),
        "language_server.exe".to_string(),
        "agy.exe".to_string(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_json(num_turns: u64, total_tokens: u64) -> String {
        let template = r#"{
          "conversation_id":"test",
          "status":"SUCCESS",
          "response":"",
          "num_turns":NUM_TURNS,
          "usage":{"input_tokens":0,"output_tokens":0,"total_tokens":TOTAL_TOKENS},
          "command":{
            "name":"usage",
            "data":{
              "groups":[
                {"id":"gemini","name":"Gemini Models","buckets":[
                  {"id":"gemini-5h","window":"5h","remaining_fraction":0.75,"reset_time":"2026-10-31T01:35:17Z"},
                  {"id":"gemini-weekly","window":"weekly","remaining_fraction":0.32,"reset_time":"2026-11-06T19:00:00Z"}
                ]},
                {"id":"3p","name":"Claude and GPT models","buckets":[
                  {"id":"3p-5h","window":"5h","remaining_fraction":0.12,"reset_time":"2026-10-31T02:35:17Z"},
                  {"id":"3p-weekly","window":"weekly","remaining_fraction":63,"reset_time":"2026-11-04T07:00:00Z"}
                ]}
              ]
            }
          }
        }"#;
        template
            .replace("NUM_TURNS", &num_turns.to_string())
            .replace("TOTAL_TOKENS", &total_tokens.to_string())
    }

    #[test]
    fn parses_native_usage_schema() {
        let snapshot = parse_usage_json(&sample_json(0, 0)).unwrap();
        assert_eq!(snapshot.gemini.five_hour.remaining_fraction, 0.75);
        assert_eq!(snapshot.gemini.weekly.remaining_fraction, 0.32);
        assert_eq!(snapshot.claude_gpt.five_hour.remaining_fraction, 0.12);
        assert_eq!(snapshot.claude_gpt.weekly.remaining_fraction, 0.63);
        assert_eq!(
            snapshot.gemini.five_hour.reset_unix,
            parse_reset_time("2026-10-31T01:35:17Z")
        );
    }

    #[test]
    fn rejects_model_turns() {
        assert!(parse_usage_json(&sample_json(1, 0)).is_err());
        assert!(parse_usage_json(&sample_json(0, 10)).is_err());
    }

    #[test]
    fn parses_iso8601_reset_times() {
        assert_eq!(parse_reset_time("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_reset_time("1970-01-01T01:00:00+01:00"), Some(0));
        assert_eq!(parse_reset_time("1970-01-01T00:30:00.000Z"), Some(1800));
    }

    #[test]
    fn formats_countdowns() {
        let now = 1_000;
        assert_eq!(format_countdown(Some(now + 28 * 60), now), "28m");
        assert_eq!(
            format_countdown(Some(now + 2 * 3600 + 5 * 60), now),
            "2h 5m"
        );
        assert_eq!(
            format_countdown(Some(now + (6 * 24 * 60 + 19 * 60) * 60), now),
            "6d 19h"
        );
        assert_eq!(format_countdown(Some(now + 2 * 3600), now), "2h");
        assert_eq!(format_countdown(Some(now - 1), now), "now");
    }

    #[test]
    fn parses_agy_versions() {
        assert_eq!(parse_agy_version("agy 1.3.5"), Some((1, 3, 5)));
        assert_eq!(
            parse_agy_version("Antigravity CLI version 1.1.11"),
            Some((1, 1, 11))
        );
        assert_eq!(parse_agy_version("agy/1.2.9-windows"), Some((1, 2, 9)));
        assert_eq!(parse_agy_version("unknown"), None);
    }

    #[test]
    fn parses_alternate_key_shapes() {
        let raw = r#"{
          "status":"SUCCESS",
          "num_turns":0,
          "usage":{"total_tokens":0},
          "command":{
            "name":"usage",
            "data":{
              "groups":{
                "first":{"label":"Gemini Models","windows":{
                  "five":{"id":"five_hour","remainingFraction":75,"resetAt":"2026-10-31T01:35:17Z"},
                  "week":{"id":"weekly","remainingPercent":32,"resetAt":"2026-11-06T19:00:00Z"}
                }},
                "second":{"label":"Claude and GPT models","windows":{
                  "five":{"id":"session","remainingFraction":"12%","resetAt":"2026-10-31T02:35:17Z"},
                  "week":{"id":"week","remainingPercent":63,"resetAt":"2026-11-04T07:00:00Z"}
                }}
              }
            }
          }
        }"#;
        let snapshot = parse_usage_json(raw).unwrap();
        assert_eq!(snapshot.gemini.five_hour.remaining_fraction, 0.75);
        assert_eq!(snapshot.claude_gpt.five_hour.remaining_fraction, 0.12);
        assert_eq!(snapshot.claude_gpt.weekly.remaining_fraction, 0.63);
    }
}
