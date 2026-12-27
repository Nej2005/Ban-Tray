use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    mem::{size_of, zeroed},
    os::windows::{io::AsRawHandle, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Command, Stdio},
    ptr::null,
    sync::mpsc,
    thread,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::{
        JobObjects::*,
        Threading::{BELOW_NORMAL_PRIORITY_CLASS, CREATE_NEW_CONSOLE, CREATE_NO_WINDOW},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Provider {
    Codex,
    Antigravity,
    Claude,
}

impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity",
            Self::Claude => "Claude",
        }
    }
    fn cli(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Antigravity => "agy",
            Self::Claude => "claude",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub provider: Provider,
    pub label: String,
    /// None uses the provider's existing default sign-in.
    pub profile: Option<PathBuf>,
}
impl Account {
    /// The label of an account that has no name of its own.
    pub const UNNAMED: &str = "Default";

    pub fn named(&self) -> bool {
        self.label != Self::UNNAMED
    }
    /// What the tab is called: its own name, or the provider's.
    pub fn name(&self) -> &str {
        if self.named() {
            &self.label
        } else {
            self.provider.name()
        }
    }
    /// The name with its provider, for menus and prompts.
    pub fn title(&self) -> String {
        if self.named() {
            format!("{} ({})", self.label, self.provider.name())
        } else {
            self.provider.name().into()
        }
    }
    pub fn rename(&mut self, name: &str) {
        let name = name.trim();
        self.label = if name.is_empty() || name == self.provider.name() {
            Self::UNNAMED.into()
        } else {
            name.into()
        };
    }
    /// Whether both entries track the same sign-in, whatever they are called.
    pub fn same_profile(&self, other: &Self) -> bool {
        self.provider == other.provider && self.profile == other.profile
    }
}

pub fn defaults() -> Vec<Account> {
    [Provider::Codex, Provider::Antigravity, Provider::Claude]
        .into_iter()
        .map(|provider| Account {
            provider,
            label: Account::UNNAMED.into(),
            profile: None,
        })
        .collect()
}

pub struct Limit {
    pub name: String,
    pub window: String,
    pub remaining: f64,
    pub reset: Option<i64>,
}
impl Limit {
    /// Whole percent left. Only truly untouched or empty quota reads as 100 or 0.
    pub fn percent(&self) -> u8 {
        let n = self.remaining.round() as u8;
        if self.remaining > 0. && self.remaining < 100. {
            n.clamp(1, 99)
        } else {
            n
        }
    }
}
pub struct Reading {
    pub at: i64,
    /// The signed-in account, when the provider reports it.
    pub email: Option<String>,
    pub limits: Vec<Limit>,
}
type Result<T> = std::result::Result<T, String>;

fn stamp(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| {
            DateTime::parse_from_rfc3339(v.as_str()?)
                .ok()
                .map(|d| d.timestamp())
        })
        .filter(|t| *t > 0)
}

/// Providers spell the same window differently, so show one name for each.
fn window_name(raw: &str) -> String {
    match raw {
        "5h" | "session" => "5-hour".into(),
        "7d" => "Weekly".into(),
        w if w.starts_with("weekly") => "Weekly".into(),
        w => w.replace('_', " "),
    }
}

fn parse_ants(data: &Value) -> Vec<Limit> {
    let mut limits = Vec::new();
    for group in data
        .pointer("/command/data/groups")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        for b in group["buckets"].as_array().into_iter().flatten() {
            if let Some(f) = b["remaining_fraction"].as_f64() {
                let group = group["name"].as_str().unwrap_or("Model");
                let group = group
                    .strip_suffix(" models")
                    .or_else(|| group.strip_suffix(" Models"))
                    .unwrap_or(group);
                let window = b["window"]
                    .as_str()
                    .or(b["name"].as_str())
                    .unwrap_or("Quota");
                limits.push(Limit {
                    name: group.into(),
                    window: window_name(window),
                    remaining: (100. * f).clamp(0., 100.),
                    reset: stamp(&b["reset_time"]),
                });
            }
        }
    }
    limits
}

fn parse_codex(data: &Value) -> Vec<Limit> {
    let mut limits = Vec::new();
    fn add(limits: &mut Vec<Limit>, prefix: &str, pool: &Value) {
        for key in ["primary", "secondary"] {
            let v = &pool[key];
            if let Some(used) = v["usedPercent"].as_f64() {
                let window = match v["windowDurationMins"].as_i64() {
                    Some(m) if m > 0 && m % 1440 == 0 => format!("{}d", m / 1440),
                    Some(m) if m > 0 && m % 60 == 0 => format!("{}h", m / 60),
                    Some(m) => format!("{m}m"),
                    None => key.to_owned(),
                };
                limits.push(Limit {
                    name: if prefix == "codex" { "Codex" } else { prefix }.into(),
                    window: window_name(&window),
                    remaining: (100. - used).clamp(0., 100.),
                    reset: stamp(&v["resetsAt"]),
                });
            }
        }
    }
    if let Some(map) = data["rateLimitsByLimitId"].as_object() {
        for (id, pool) in map {
            add(&mut limits, pool["limitName"].as_str().unwrap_or(id), pool);
        }
    }
    if limits.is_empty() {
        add(&mut limits, "Codex", &data["rateLimits"]);
    }
    limits
}

fn parse_claude(data: &Value) -> Vec<Limit> {
    let mut limits = Vec::new();
    for v in data["limits"].as_array().into_iter().flatten() {
        if let Some(n) = v["percent"].as_f64() {
            limits.push(Limit {
                name: v
                    .pointer("/scope/model/display_name")
                    .and_then(Value::as_str)
                    .unwrap_or("All models")
                    .into(),
                window: window_name(v["kind"].as_str().unwrap_or("Usage")),
                remaining: (100. - n).clamp(0., 100.),
                reset: stamp(&v["resets_at"]),
            });
        }
    }
    if limits.is_empty() {
        for (k, name, window) in [
            ("five_hour", "All models", "5h"),
            ("seven_day", "All models", "7d"),
            ("seven_day_opus", "Opus", "7d"),
            ("seven_day_sonnet", "Sonnet", "7d"),
        ] {
            if let Some(n) = data[k]["utilization"].as_f64() {
                limits.push(Limit {
                    name: name.into(),
                    window: window_name(window),
                    remaining: (100. - n).clamp(0., 100.),
                    reset: stamp(&data[k]["resets_at"]),
                });
            }
        }
    }
    limits
}

fn claude_cache(profile: &Option<PathBuf>) -> Result<Reading> {
    let home = PathBuf::from(env::var_os("USERPROFILE").ok_or("Home folder unavailable")?);
    let dir = profile
        .clone()
        .or_else(|| env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from))
        .unwrap_or_else(|| home.join(".claude"));
    let mut path = dir.join(".claude.json");
    if !path.exists() && dir == home.join(".claude") {
        path = home.join(".claude.json");
    }
    // This file is large. Naming the two needed parts lets the parser skip the rest.
    #[derive(Deserialize)]
    struct State {
        #[serde(default, rename = "cachedUsageUtilization")]
        cache: Value,
        #[serde(default, rename = "oauthAccount")]
        account: Value,
    }
    let bytes =
        fs::read(path).map_err(|_| "Open Claude Code and type /usage to read this account.")?;
    let State { cache, account } = serde_json::from_slice(&bytes)
        .map_err(|_| "Claude state is being updated; refresh again")?;
    if cache["accountUuid"].as_str().is_none() || cache["accountUuid"] != account["accountUuid"] {
        return Err("Open Claude Code and type /usage to read this account.".into());
    }
    let at = cache["fetchedAtMs"]
        .as_i64()
        .ok_or("Claude snapshot has no timestamp")?
        / 1000;
    let email = account["emailAddress"].as_str().map(str::to_owned);
    checked(at, email, parse_claude(&cache["utilization"]))
}

fn exe(name: &str) -> Result<PathBuf> {
    let file = format!("{name}.exe");
    if let Some(path) = env::var_os("PATH").and_then(|p| {
        env::split_paths(&p)
            .filter(|p| p.is_absolute())
            .map(|p| p.join(&file))
            .find(|p| p.is_file())
    }) {
        return Ok(path);
    }
    if name == "codex" {
        if let Some(base) = env::var_os("APPDATA") {
            let root = PathBuf::from(base).join("npm/node_modules/@openai/codex/node_modules/@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc");
            for rel in ["bin/codex.exe", "codex/codex.exe"] {
                let path = root.join(rel);
                if path.is_file() {
                    return Ok(path);
                }
            }
        }
    }
    Err(format!("Install {name} CLI and sign in to this profile"))
}

/// Holds a helper and everything it starts. Dropping it, or Ban-Tray exiting, ends them all.
struct Job(HANDLE);
impl Job {
    fn holding(child: &Child) -> Self {
        unsafe {
            let job = CreateJobObjectW(null(), null());
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            AssignProcessToJobObject(job, child.as_raw_handle());
            Self(job)
        }
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

fn invoke<T: Send + 'static>(
    mut cmd: Command,
    read: impl FnOnce(std::process::ChildStdin, ChildStdout) -> Result<T> + Send + 'static,
) -> Result<T> {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        // Low priority, so a check never slows down what is on screen.
        .creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    let mut child = cmd.spawn().map_err(|_| "Could not launch provider CLI")?;
    let _job = Job::holding(&child);
    let input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(read(input, output));
    });
    let result = rx.recv_timeout(Duration::from_secs(35));
    let _ = child.kill();
    let _ = child.wait();
    result.map_err(|_| "Provider timed out; refresh again".to_string())?
}

fn codex(profile: &Option<PathBuf>) -> Result<Reading> {
    let mut cmd = Command::new(exe("codex")?);
    cmd.arg("app-server");
    if let Some(p) = profile {
        cmd.env("CODEX_HOME", p);
    }
    invoke(cmd, |mut input, output| {
        let mut lines = BufReader::new(output).lines();
        // Replies may arrive in any order, so collect all of `ids` before returning them.
        let mut response = |ids: &[i64]| -> Result<Vec<Value>> {
            let mut replies = vec![None; ids.len()];
            for line in lines.by_ref() {
                let line = line.map_err(|_| "Codex stream unavailable")?;
                let Ok(mut v) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if let Some(i) = ids.iter().position(|id| v["id"].as_i64() == Some(*id)) {
                    replies[i] = Some(v["result"].take());
                }
                if replies.iter().all(Option::is_some) {
                    return Ok(replies.into_iter().flatten().collect());
                }
            }
            Err("Codex CLI closed before reporting quota".into())
        };
        writeln!(input, "{}",
            json!({"method":"initialize","id":1,"params":{"clientInfo":{"name":"ban_tray","version":"0.1.0","title":"Ban-Tray"}}}),
        ).and_then(|_|input.flush()).map_err(|_|"Codex CLI closed")?;
        response(&[1])?;
        // The initialized notification precedes the first request on the same stream.
        writeln!(input, "{}", json!({"method":"initialized"})).map_err(|_| "Codex CLI closed")?;
        for request in [
            json!({"method":"account/rateLimits/read","id":2,"params":null}),
            json!({"method":"account/read","id":3,"params":{"refreshToken":false}}),
        ] {
            writeln!(input, "{request}").map_err(|_| "Codex CLI closed")?;
        }
        input.flush().map_err(|_| "Codex CLI closed")?;
        // A failed request has no result. The email is optional, the quota is not.
        let replies = response(&[2, 3])?;
        if replies[0].is_null() {
            return Err("Quota unavailable; check this Codex profile's sign-in".into());
        }
        let email = replies[1]["account"]["email"].as_str().map(str::to_owned);
        checked(Utc::now().timestamp(), email, parse_codex(&replies[0]))
    })
}

/// Antigravity states its account only in its run log:
/// `applyAuthResult: email=name@example.com, authMethod=…`
fn logged_email(log: &str) -> Option<String> {
    let (_, rest) = log.rsplit_once("applyAuthResult: email=")?;
    let email = rest.split([',', ' ', '\r', '\n']).next()?;
    email.contains('@').then(|| email.to_owned())
}

/// Gives `agy` a sign-in of its own inside `profile`.
///
/// Antigravity normally keeps one Google sign-in for the whole computer, in Windows Credential
/// Manager, and `--gemini_dir` alone still uses that one. In a remote session it keeps the
/// sign-in in a file under that folder instead, and leaves the shared one alone.
fn separate_antigravity(cmd: &mut Command, profile: &Path) {
    cmd.arg("--gemini_dir")
        .arg(profile)
        .env("SSH_CONNECTION", "127.0.0.1 0 127.0.0.1 0");
}

/// The provider's own sign-in command, with the result kept in `profile`.
pub fn login(provider: Provider, profile: &Path) -> Result<Command> {
    let mut cmd = Command::new(exe(provider.cli())?);
    match provider {
        Provider::Codex => cmd.env("CODEX_HOME", profile).arg("login"),
        Provider::Claude => cmd
            .env("CLAUDE_CONFIG_DIR", profile)
            .args(["auth", "login"]),
        Provider::Antigravity => {
            separate_antigravity(&mut cmd, profile);
            cmd.arg("login")
        }
    };
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    Ok(cmd)
}

/// Opens Claude Code in its own window, since only it can update its usage snapshot.
pub fn open_claude(profile: &Option<PathBuf>) -> Result<()> {
    let mut cmd = Command::new(exe(Provider::Claude.cli())?);
    if let Some(p) = profile {
        cmd.env("CLAUDE_CONFIG_DIR", p);
    }
    if let Some(home) = env::var_os("USERPROFILE") {
        cmd.current_dir(home);
    }
    cmd.creation_flags(CREATE_NEW_CONSOLE)
        .spawn()
        .map(drop)
        .map_err(|_| "Could not start Claude Code".into())
}

/// Prepares `agy` to do nothing but report quota.
///
/// In the folder it normally uses, every run also starts the user's plugins. One that is still
/// being downloaded is cut off when the run ends, and leaves megabytes behind each time. So the
/// computer's own account is checked from `spare`, a folder without plugins. It still uses the
/// shared sign-in.
fn quota_only(cmd: &mut Command, profile: Option<&Path>, spare: &Path) {
    match profile {
        Some(p) => separate_antigravity(cmd, p),
        None => {
            cmd.arg("--gemini_dir").arg(spare);
        }
    }
    // Ending the check could cut an update short. `agy` still updates when it is used normally.
    cmd.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
}

fn antigravity(profile: &Option<PathBuf>) -> Result<Reading> {
    let mut cmd = Command::new(exe("agy")?);
    let local = env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not set")?;
    let spare = PathBuf::from(local).join("Ban-Tray").join("antigravity");
    quota_only(&mut cmd, profile.as_deref(), &spare);
    // A log of our own holds the email and keeps each check from adding one to the profile. Its
    // name never changes, so a check that was cut off leaves at most one behind.
    let _ = fs::create_dir_all(&spare);
    let log = spare.join("check.log");
    let _ = fs::remove_file(&log);
    cmd.arg("--log-file").arg(&log).args(["usage", "--json"]);
    let data = invoke(cmd, |input, out| {
        drop(input);
        serde_json::from_reader::<_, Value>(BufReader::new(out))
            .map_err(|_| "Open agy and sign in to this profile".into())
    });
    let email = fs::read_to_string(&log).ok().and_then(|l| logged_email(&l));
    let _ = fs::remove_file(&log);
    checked(Utc::now().timestamp(), email, parse_ants(&data?))
}

fn checked(at: i64, email: Option<String>, limits: Vec<Limit>) -> Result<Reading> {
    if limits.is_empty() {
        Err("No quota windows reported for this account".into())
    } else {
        Ok(Reading { at, email, limits })
    }
}

pub fn read(account: &Account) -> Result<Reading> {
    if account.profile.as_deref().is_some_and(|p| !Path::is_dir(p)) {
        return Err("Profile folder is missing".into());
    }
    match account.provider {
        Provider::Claude => claude_cache(&account.profile),
        Provider::Codex => codex(&account.profile),
        Provider::Antigravity => antigravity(&account.profile),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn absent_resets_are_not_dates() {
        assert_eq!(stamp(&json!("1970-01-01T00:00:00Z")), None);
        assert_eq!(stamp(&json!(0)), None);
        assert_eq!(stamp(&Value::Null), None);
    }
    #[test]
    fn codex_keeps_both_windows_and_handles_older_servers() {
        let pool = json!({"primary":{"usedPercent":17,"windowDurationMins":300,"resetsAt":1900000000},"secondary":{"usedPercent":100,"windowDurationMins":10080}});
        for payload in [
            json!({"rateLimits":pool}),
            json!({"rateLimits":pool,"rateLimitsByLimitId":{"codex":pool}}),
        ] {
            let v = parse_codex(&payload);
            assert_eq!(v.len(), 2);
            assert_eq!(v[0].remaining, 83.);
            assert_eq!(v[0].reset, Some(1900000000));
            assert_eq!(v[1].reset, None);
            assert_eq!((&*v[0].name, &*v[0].window), ("Codex", "5-hour"));
            assert_eq!(v[1].window, "Weekly");
        }
    }
    #[test]
    fn missing_and_empty_antigravity_buckets_are_distinct() {
        let payload = json!({"command":{"data":{"groups":[{"name":"Gemini","buckets":[{"window":"weekly"},{"window":"session","remaining_fraction":0,"reset_time":"2030-01-01T08:00:00+08:00"}]}]}}});
        let v = parse_ants(&payload);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].remaining, 0.);
        assert_eq!(v[0].reset, Some(1893456000));
    }
    #[test]
    fn antigravity_email_comes_from_the_latest_sign_in() {
        let line = |e: &str| {
            format!("I1227 14:03 server_oauth.go:390] applyAuthResult: email={e}, authMethod=consumer\r\n")
        };
        let log = line("old@example.com") + &line("new@example.com") + "I1227 done\n";
        assert_eq!(logged_email(&log).as_deref(), Some("new@example.com"));
        assert_eq!(logged_email(&line("")), None);
        assert_eq!(logged_email("no sign-in here"), None);
    }
    #[test]
    fn added_accounts_never_share_the_main_sign_in() {
        let profile = Path::new(r"C:\profiles\second");
        let mut cmd = Command::new("agy");
        separate_antigravity(&mut cmd, profile);
        assert!(cmd.get_args().any(|a| a == profile.as_os_str()));
        assert!(cmd
            .get_envs()
            .any(|(k, v)| k == "SSH_CONNECTION" && v.is_some()));
        for (provider, key) in [
            (Provider::Codex, "CODEX_HOME"),
            (Provider::Claude, "CLAUDE_CONFIG_DIR"),
        ] {
            // Skipped where the CLI is not installed.
            if let Ok(cmd) = login(provider, profile) {
                assert!(cmd
                    .get_envs()
                    .any(|(k, v)| k == key && v == Some(profile.as_os_str())));
            }
        }
    }
    #[test]
    fn checks_leave_plugins_and_updates_alone() {
        let (second, spare) = (Path::new(r"C:\profiles\second"), Path::new(r"C:\spare"));
        for (profile, folder) in [(None, spare), (Some(second), second)] {
            let mut cmd = Command::new("agy");
            quota_only(&mut cmd, profile, spare);
            let args: Vec<_> = cmd.get_args().collect();
            assert_eq!(args, ["--gemini_dir".as_ref(), folder.as_os_str()]);
            let set = |key: &str| cmd.get_envs().any(|(k, v)| k == key && v.is_some());
            assert!(set("AGY_CLI_DISABLE_AUTO_UPDATE"));
            // Only added accounts have a sign-in of their own.
            assert_eq!(set("SSH_CONNECTION"), profile.is_some());
        }
    }
    #[test]
    fn renaming_keeps_the_provider_and_can_be_undone() {
        let mut a = defaults().remove(0);
        a.rename("  Work  ");
        assert_eq!((a.name(), &*a.title()), ("Work", "Work (Codex)"));
        assert!(a.same_profile(&defaults()[0]));
        for blank in ["", "   ", "Codex"] {
            a.rename("Work");
            a.rename(blank);
            assert_eq!((a.name(), a.named()), ("Codex", false));
        }
    }
    #[test]
    fn nearly_full_and_nearly_empty_are_not_rounded_away() {
        for (remaining, shown) in [(0., 0), (0.3, 1), (67.6, 68), (99.8, 99), (100., 100)] {
            let limit = Limit {
                name: String::new(),
                window: String::new(),
                remaining,
                reset: None,
            };
            assert_eq!(limit.percent(), shown);
        }
    }
    #[test]
    fn claude_uses_scoped_limits_once() {
        let data = json!({"five_hour":{"utilization":97},"limits":[{"kind":"session","percent":97},{"kind":"weekly_scoped","scope":{"model":{"display_name":"Example"}},"percent":9.5}]});
        let v = parse_claude(&data);
        assert_eq!(v.len(), 2);
        assert_eq!((&*v[0].name, &*v[0].window), ("All models", "5-hour"));
        assert_eq!((&*v[1].name, &*v[1].window), ("Example", "Weekly"));
        assert_eq!(v[1].remaining, 90.5);
    }
}
