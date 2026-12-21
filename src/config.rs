#![allow(dead_code)] // Full runtime wiring completes in Commit 2/3.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};
use reqwest::Url;
use reqwest::header::HeaderValue;
use serde::Deserialize;

use crate::api::AuthHeader;

const CONFIG_DIR_NAME: &str = "canvas-tui";
const LEGACY_CONFIG_DIR_NAME: &str = "camino-tui";
const CONFIG_FILE_NAME: &str = "config.toml";
const SESSION_FILE_NAME: &str = "session.json";

const ENV_CONFIG: &str = "CANVAS_CONFIG";
const ENV_BASE_URL: &str = "CANVAS_BASE_URL";
const ENV_TOKEN: &str = "CANVAS_TOKEN";
const ENV_COOKIE: &str = "CANVAS_COOKIE";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuthMode {
    #[default]
    Pat,
    SessionCookie,
}

#[derive(Clone)]
pub struct AppConfig {
    pub base_url: String,
    pub auth_mode: AuthMode,
    pub auth: Option<AuthHeader>,
    pub download_dir: Option<PathBuf>,
    pub download_dir_error: Option<String>,
    pub mouse: bool,
    pub persist_session: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            auth_mode: AuthMode::Pat,
            auth: None,
            download_dir: None,
            download_dir_error: None,
            mouse: false,
            persist_session: true,
        }
    }
}

impl fmt::Debug for AppConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppConfig")
            .field("base_url", &self.base_url)
            .field("auth_mode", &self.auth_mode)
            .field("auth", &self.auth)
            .field("download_dir", &self.download_dir)
            .field("download_dir_error", &self.download_dir_error)
            .field("mouse", &self.mouse)
            .field("persist_session", &self.persist_session)
            .finish()
    }
}

impl AppConfig {
    pub fn parsed_base_url(&self) -> anyhow::Result<Url> {
        validate_base_url(&self.base_url)
    }

    pub fn require_download_dir(&self) -> anyhow::Result<&Path> {
        if let Some(dir) = self.download_dir.as_deref() {
            Ok(dir)
        } else {
            let reason = self
                .download_dir_error
                .as_deref()
                .unwrap_or("download directory is unavailable");
            Err(anyhow!("{reason}"))
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    base_url: Option<String>,
    auth_mode: Option<FileAuthMode>,
    token: Option<String>,
    download_dir: Option<String>,
    mouse: Option<bool>,
    persist_session: Option<bool>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FileAuthMode {
    Pat,
    SessionCookie,
}

impl From<FileAuthMode> for AuthMode {
    fn from(value: FileAuthMode) -> Self {
        match value {
            FileAuthMode::Pat => AuthMode::Pat,
            FileAuthMode::SessionCookie => AuthMode::SessionCookie,
        }
    }
}

/// Load configuration from process environment variables and standard config locations.
pub fn load_config() -> anyhow::Result<AppConfig> {
    load_config_with_override(None)
}

/// Load configuration, allowing an explicit CLI `--config <path>` override.
pub fn load_config_with_override(explicit_config: Option<&Path>) -> anyhow::Result<AppConfig> {
    let canvas_config = match explicit_config {
        Some(p) => Some(
            p.to_str()
                .ok_or_else(|| anyhow!("--config path is not valid UTF-8"))?
                .to_owned(),
        ),
        None => read_utf8_env(ENV_CONFIG)?,
    };
    let canvas_base_url = read_utf8_env(ENV_BASE_URL)?;
    let canvas_token = read_utf8_env(ENV_TOKEN)?;
    let canvas_cookie = read_utf8_env(ENV_COOKIE)?;

    resolve_config(
        |key| match key {
            ENV_CONFIG => canvas_config.clone(),
            ENV_BASE_URL => canvas_base_url.clone(),
            ENV_TOKEN => canvas_token.clone(),
            ENV_COOKIE => canvas_cookie.clone(),
            _ => None,
        },
        dirs::home_dir(),
        dirs::config_dir(),
        dirs::download_dir(),
    )
}

/// Default location for the route-only tab recovery snapshot (`session.json`).
pub fn default_session_path() -> Option<PathBuf> {
    dirs::home_dir()
        .map(|h| {
            h.join(".config")
                .join(CONFIG_DIR_NAME)
                .join(SESSION_FILE_NAME)
        })
        .or_else(|| dirs::config_dir().map(|c| c.join(CONFIG_DIR_NAME).join(SESSION_FILE_NAME)))
}

/// Pure testable config resolver that does not read or mutate process environment variables.
pub fn resolve_config<F>(
    env_lookup: F,
    home_dir: Option<PathBuf>,
    config_dir: Option<PathBuf>,
    default_download_dir: Option<PathBuf>,
) -> anyhow::Result<AppConfig>
where
    F: Fn(&str) -> Option<String>,
{
    let file_cfg = load_file_config(&env_lookup, home_dir.as_deref(), config_dir.as_deref())?;

    let raw_base_url = match env_lookup(ENV_BASE_URL) {
        Some(v) => v,
        None => file_cfg.base_url.ok_or_else(|| {
            anyhow!(
                "missing Canvas base_url: set {ENV_BASE_URL} or add `base_url = \"https://your-school.instructure.com\"` to ~/.config/{CONFIG_DIR_NAME}/{CONFIG_FILE_NAME} (see docs/getting-started.md)"
            )
        })?,
    };
    let parsed_base = validate_base_url(&raw_base_url)?;
    let base_url = parsed_base.origin().ascii_serialization();

    let auth_mode = file_cfg.auth_mode.map(AuthMode::from).unwrap_or_default();
    let auth = match auth_mode {
        AuthMode::Pat => {
            let raw_token = match env_lookup(ENV_TOKEN) {
                Some(v) => v,
                None => file_cfg.token.ok_or_else(|| {
                    anyhow!("missing personal access token: set {ENV_TOKEN} or configure `token` in {CONFIG_FILE_NAME}")
                })?,
            };
            validate_pat_header(&raw_token)?
        }
        AuthMode::SessionCookie => {
            if file_cfg.token.is_some() {
                bail!("`token` in {CONFIG_FILE_NAME} is only allowed when auth_mode = \"pat\"");
            }
            let raw_cookie = env_lookup(ENV_COOKIE).ok_or_else(|| {
                anyhow!("auth_mode = \"session_cookie\" requires {ENV_COOKIE} to be explicitly set")
            })?;
            validate_cookie_header(&raw_cookie)?
        }
    };

    let (download_dir, download_dir_error) =
        resolve_download_dir(file_cfg.download_dir.as_deref(), default_download_dir);

    Ok(AppConfig {
        base_url,
        auth_mode,
        auth: Some(auth),
        download_dir,
        download_dir_error,
        mouse: file_cfg.mouse.unwrap_or(false),
        persist_session: file_cfg.persist_session.unwrap_or(true),
    })
}

/// Validate a Canvas base URL: HTTPS origin only (or HTTP on loopback for local demo/testing),
/// no credentials/userinfo, no query, no fragment, and no path beyond `/`.
pub fn validate_base_url(raw: &str) -> anyhow::Result<Url> {
    if raw.is_empty() || raw.chars().all(char::is_whitespace) {
        bail!("base_url must not be empty");
    }

    if has_raw_userinfo(raw) {
        bail!("base_url must not contain credentials/userinfo");
    }

    let url = Url::parse(raw).map_err(|_| anyhow!("base_url is not a valid URL"))?;

    let is_loopback = matches!(
        url.host_str(),
        Some("127.0.0.1" | "localhost" | "[::1]" | "::1")
    );
    if url.scheme() != "https" && !(url.scheme() == "http" && is_loopback) {
        bail!("base_url must use https scheme (http is allowed only for localhost demo/testing)");
    }

    if url.host_str().is_none() {
        bail!("base_url must include a host");
    }

    if !url.username().is_empty() || url.password().is_some() {
        bail!("base_url must not contain credentials/userinfo");
    }

    if url.query().is_some() {
        bail!("base_url must not contain a query string");
    }

    if url.fragment().is_some() {
        bail!("base_url must not contain a fragment");
    }

    if url.path() != "/" {
        bail!("base_url must not contain a path beyond `/`");
    }

    Ok(url)
}

fn read_utf8_env(name: &str) -> anyhow::Result<Option<String>> {
    match std::env::var_os(name) {
        None => Ok(None),
        Some(val) => val
            .into_string()
            .map(Some)
            .map_err(|_| anyhow!("environment variable {name} is not valid UTF-8")),
    }
}

fn load_file_config<F>(
    env_lookup: &F,
    home_dir: Option<&Path>,
    config_dir: Option<&Path>,
) -> anyhow::Result<FileConfig>
where
    F: Fn(&str) -> Option<String>,
{
    if let Some(explicit) = env_lookup(ENV_CONFIG) {
        if explicit.trim().is_empty() {
            bail!("{ENV_CONFIG} is set but empty");
        }
        let path = PathBuf::from(explicit);
        let contents = fs::read_to_string(&path).with_context(|| {
            format!(
                "failed to read config file specified by {ENV_CONFIG}: {}",
                path.display()
            )
        })?;
        return parse_toml_config(&contents, &path);
    }

    let primary = home_dir.map(|h| {
        h.join(".config")
            .join(CONFIG_DIR_NAME)
            .join(CONFIG_FILE_NAME)
    });
    if let Some(ref path) = primary
        && let Some(cfg) = read_optional_config(path)?
    {
        return Ok(cfg);
    }

    let fallback = config_dir.map(|c| c.join(CONFIG_DIR_NAME).join(CONFIG_FILE_NAME));
    if let Some(ref path) = fallback
        && primary.as_deref() != Some(path.as_path())
        && let Some(cfg) = read_optional_config(path)?
    {
        return Ok(cfg);
    }

    // Backwards-compatible fallback for pre-rebrand `camino-tui/config.toml`.
    let legacy_home = home_dir.map(|h| {
        h.join(".config")
            .join(LEGACY_CONFIG_DIR_NAME)
            .join(CONFIG_FILE_NAME)
    });
    if let Some(ref path) = legacy_home
        && let Some(cfg) = read_optional_config(path)?
    {
        return Ok(cfg);
    }
    let legacy_xdg = config_dir.map(|c| c.join(LEGACY_CONFIG_DIR_NAME).join(CONFIG_FILE_NAME));
    if let Some(ref path) = legacy_xdg
        && legacy_home.as_deref() != Some(path.as_path())
        && let Some(cfg) = read_optional_config(path)?
    {
        return Ok(cfg);
    }

    Ok(FileConfig::default())
}

fn read_optional_config(path: &Path) -> anyhow::Result<Option<FileConfig>> {
    match fs::read_to_string(path) {
        Ok(contents) => parse_toml_config(&contents, path).map(Some),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => {
            Err(err).with_context(|| format!("failed to read config file {}", path.display()))
        }
    }
}

fn parse_toml_config(contents: &str, path: &Path) -> anyhow::Result<FileConfig> {
    // Do not propagate toml::de::Error text, which can include source snippets containing tokens.
    toml::from_str::<FileConfig>(contents).map_err(|_| {
        anyhow!(
            "failed to parse config file {}: invalid TOML syntax or unsupported field",
            path.display()
        )
    })
}

fn validate_pat_header(raw_token: &str) -> anyhow::Result<AuthHeader> {
    if raw_token.is_empty() || raw_token.chars().all(char::is_whitespace) {
        bail!("personal access token must not be empty");
    }

    if raw_token
        .bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        bail!("personal access token contains invalid HTTP header characters");
    }

    let header_value = format!("Bearer {raw_token}");
    let mut hv = HeaderValue::from_str(&header_value)
        .map_err(|_| anyhow!("personal access token contains invalid HTTP header characters"))?;
    hv.set_sensitive(true);
    Ok(AuthHeader::Bearer(hv))
}

fn validate_cookie_header(raw_cookie: &str) -> anyhow::Result<AuthHeader> {
    if raw_cookie.is_empty() || raw_cookie.chars().all(char::is_whitespace) {
        bail!("session cookie must not be empty");
    }

    let mut hv = HeaderValue::from_str(raw_cookie)
        .map_err(|_| anyhow!("session cookie contains invalid HTTP header characters"))?;
    hv.set_sensitive(true);
    Ok(AuthHeader::Cookie(hv))
}

fn resolve_download_dir(
    configured: Option<&str>,
    default_download_dir: Option<PathBuf>,
) -> (Option<PathBuf>, Option<String>) {
    let candidate = match configured {
        Some(raw) => {
            if raw.trim().is_empty() {
                return (None, Some("configured download_dir is empty".to_owned()));
            }
            PathBuf::from(raw)
        }
        None => match default_download_dir {
            Some(path) => path,
            None => {
                return (
                    None,
                    Some("no download directory configured or detected".to_owned()),
                );
            }
        },
    };

    if !candidate.is_absolute() {
        return (
            None,
            Some("download_dir must be an absolute path".to_owned()),
        );
    }

    if !candidate.exists() {
        return (None, Some("download_dir does not exist".to_owned()));
    }

    if !candidate.is_dir() {
        return (None, Some("download_dir is not a directory".to_owned()));
    }

    (Some(candidate), None)
}

fn has_raw_userinfo(raw: &str) -> bool {
    let rest = if let Some(idx) = raw.find("://") {
        &raw[idx + 3..]
    } else {
        return false;
    };

    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    rest[..authority_end].contains('@')
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use tempfile::TempDir;

    use super::*;

    fn env_map(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |key| map.get(key).cloned()
    }

    fn write_config(dir: &Path, contents: &str) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let path = dir.join(CONFIG_FILE_NAME);
        fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn missing_base_url_fails_and_legacy_config_dir_falls_back() {
        let dl = TempDir::new().unwrap();
        let err = resolve_config(
            env_map(&[(ENV_TOKEN, "tok-123")]),
            None,
            None,
            Some(dl.path().to_path_buf()),
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("CANVAS_BASE_URL"));

        let cfg = resolve_config(
            env_map(&[
                (ENV_BASE_URL, "https://canvas.example.edu"),
                (ENV_TOKEN, "tok-123"),
            ]),
            None,
            None,
            Some(dl.path().to_path_buf()),
        )
        .unwrap();
        assert_eq!(cfg.base_url, "https://canvas.example.edu");
        assert!(cfg.persist_session);
        assert!(!cfg.mouse);

        // Legacy `~/.config/camino-tui/config.toml` still loads when `canvas-tui` is absent.
        let home = TempDir::new().unwrap();
        let legacy_dir = home.path().join(".config").join(LEGACY_CONFIG_DIR_NAME);
        write_config(
            &legacy_dir,
            "base_url = \"https://legacy.example.edu\"\ntoken = \"leg-tok\"\npersist_session = false\nmouse = true\n",
        );
        let leg_cfg = resolve_config(
            env_map(&[]),
            Some(home.path().to_path_buf()),
            None,
            Some(dl.path().to_path_buf()),
        )
        .unwrap();
        assert_eq!(leg_cfg.base_url, "https://legacy.example.edu");
        assert!(!leg_cfg.persist_session);
        assert!(leg_cfg.mouse);
    }

    #[test]
    fn config_precedence_home_dot_config_over_config_dir_and_explicit_override() {
        let home = TempDir::new().unwrap();
        let xdg = TempDir::new().unwrap();
        let explicit_dir = TempDir::new().unwrap();

        let home_cfg_dir = home.path().join(".config").join(CONFIG_DIR_NAME);
        let fallback_cfg_dir = xdg.path().join(CONFIG_DIR_NAME);

        write_config(
            &home_cfg_dir,
            r#"
base_url = "https://home.example.edu"
token = "home-token"
"#,
        );
        write_config(
            &fallback_cfg_dir,
            r#"
base_url = "https://fallback.example.edu"
token = "fallback-token"
"#,
        );
        let explicit_path = write_config(
            explicit_dir.path(),
            r#"
base_url = "https://explicit.example.edu/"
token = "explicit-token"
"#,
        );

        // $HOME/.config wins over dirs::config_dir()
        let cfg_home = resolve_config(
            env_map(&[]),
            Some(home.path().to_path_buf()),
            Some(xdg.path().to_path_buf()),
            None,
        )
        .unwrap();
        assert_eq!(cfg_home.base_url, "https://home.example.edu");

        // CANVAS_CONFIG overrides both
        let cfg_explicit = resolve_config(
            env_map(&[(ENV_CONFIG, explicit_path.to_str().unwrap())]),
            Some(home.path().to_path_buf()),
            Some(xdg.path().to_path_buf()),
            None,
        )
        .unwrap();
        assert_eq!(cfg_explicit.base_url, "https://explicit.example.edu");

        // Remove $HOME/.config -> falls back to dirs::config_dir()
        fs::remove_file(home_cfg_dir.join(CONFIG_FILE_NAME)).unwrap();
        let cfg_fallback = resolve_config(
            env_map(&[]),
            Some(home.path().to_path_buf()),
            Some(xdg.path().to_path_buf()),
            None,
        )
        .unwrap();
        assert_eq!(cfg_fallback.base_url, "https://fallback.example.edu");
    }

    #[test]
    fn explicit_canvas_config_must_exist_and_not_be_empty() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("does-not-exist.toml");

        assert!(
            resolve_config(
                env_map(&[(ENV_CONFIG, missing.to_str().unwrap()), (ENV_TOKEN, "tok")]),
                None,
                None,
                None,
            )
            .is_err()
        );

        assert!(
            resolve_config(
                env_map(&[(ENV_CONFIG, ""), (ENV_TOKEN, "tok")]),
                None,
                None,
                None,
            )
            .is_err()
        );
    }

    #[test]
    fn malformed_toml_fails_without_leaking_token_snippet() {
        let dir = TempDir::new().unwrap();
        let path = write_config(dir.path(), "token = \"super-secret-value\n");
        let err = resolve_config(
            env_map(&[(ENV_CONFIG, path.to_str().unwrap())]),
            None,
            None,
            None,
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(!msg.contains("super-secret-value"));
    }

    #[test]
    fn unknown_toml_field_like_cookie_is_rejected() {
        let dir = TempDir::new().unwrap();
        let path = write_config(
            dir.path(),
            r#"
auth_mode = "session_cookie"
cookie = "canvas_session=abc"
"#,
        );
        let err = resolve_config(
            env_map(&[
                (ENV_CONFIG, path.to_str().unwrap()),
                (ENV_COOKIE, "canvas_session=env"),
            ]),
            None,
            None,
            None,
        )
        .unwrap_err();
        assert!(!format!("{err:#}").contains("abc"));
    }

    #[test]
    fn base_url_env_precedence_and_strict_validation() {
        let dir = TempDir::new().unwrap();
        let path = write_config(
            dir.path(),
            r#"
base_url = "https://file.example.edu"
token = "file-tok"
"#,
        );

        let cfg = resolve_config(
            env_map(&[
                (ENV_CONFIG, path.to_str().unwrap()),
                (ENV_BASE_URL, "https://env.example.edu/"),
            ]),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(cfg.base_url, "https://env.example.edu");

        let invalid = [
            "http://canvas.example.edu",
            "ftp://canvas.example.edu",
            "https://user:pass@canvas.example.edu",
            "https://@canvas.example.edu",
            "https://canvas.example.edu?token=abc",
            "https://canvas.example.edu?",
            "https://canvas.example.edu#frag",
            "https://canvas.example.edu#",
            "https://canvas.example.edu/api/v1",
            "https://canvas.example.edu//",
            "",
        ];
        for url in invalid {
            assert!(
                validate_base_url(url).is_err(),
                "expected invalid base_url to fail: {url}"
            );
        }

        assert!(validate_base_url("https://canvas.example.edu").is_ok());
        assert!(validate_base_url("https://canvas.example.edu/").is_ok());
        assert!(validate_base_url("https://canvas.example.edu:8443/").is_ok());
        assert!(validate_base_url("http://127.0.0.1:7878").is_ok());
        assert!(validate_base_url("http://localhost:7878/").is_ok());
    }

    #[test]
    fn pat_mode_precedence_empty_error_control_char_and_debug_redaction() {
        let dir = TempDir::new().unwrap();
        let path = write_config(
            dir.path(),
            r#"
base_url = "https://canvas.example.edu"
auth_mode = "pat"
token = "file-secret-token"
"#,
        );

        // Env overrides file token.
        let cfg = resolve_config(
            env_map(&[
                (ENV_CONFIG, path.to_str().unwrap()),
                (ENV_TOKEN, "env-secret-token"),
            ]),
            None,
            None,
            None,
        )
        .unwrap();
        match cfg.auth.as_ref().unwrap() {
            AuthHeader::Bearer(hv) => {
                assert_eq!(hv.to_str().unwrap(), "Bearer env-secret-token");
                assert!(hv.is_sensitive());
            }
            AuthHeader::Cookie(_) => panic!("expected Bearer header"),
        }
        let dbg = format!("{cfg:?}");
        assert!(!dbg.contains("env-secret-token"));
        assert!(!dbg.contains("file-secret-token"));
        assert!(dbg.contains("redacted"));

        // Present-but-empty env token is an error (does not fall back to file token).
        assert!(
            resolve_config(
                env_map(&[(ENV_CONFIG, path.to_str().unwrap()), (ENV_TOKEN, "")]),
                None,
                None,
                None,
            )
            .is_err()
        );

        // Control chars rejected without leaking secret.
        let err = resolve_config(
            env_map(&[(ENV_TOKEN, "secret-tok\r\nX-Injected: 1")]),
            None,
            None,
            None,
        )
        .unwrap_err();
        assert!(!format!("{err:#}").contains("secret-tok"));

        // Space/newline rejected in PAT token.
        assert!(resolve_config(env_map(&[(ENV_TOKEN, "secret tok")]), None, None, None).is_err());
    }

    #[test]
    fn session_cookie_mode_requires_canvas_cookie_rejects_file_token_and_redacts() {
        let dir = TempDir::new().unwrap();
        let path = write_config(
            dir.path(),
            r#"
base_url = "https://canvas.example.edu"
auth_mode = "session_cookie"
"#,
        );

        // Missing CANVAS_COOKIE fails.
        assert!(
            resolve_config(
                env_map(&[(ENV_CONFIG, path.to_str().unwrap())]),
                None,
                None,
                None,
            )
            .is_err()
        );

        // Empty CANVAS_COOKIE fails.
        assert!(
            resolve_config(
                env_map(&[(ENV_CONFIG, path.to_str().unwrap()), (ENV_COOKIE, "   ")]),
                None,
                None,
                None,
            )
            .is_err()
        );

        // Control char rejected without leaking cookie.
        let err = resolve_config(
            env_map(&[
                (ENV_CONFIG, path.to_str().unwrap()),
                (ENV_COOKIE, "canvas_session=super-secret\n"),
            ]),
            None,
            None,
            None,
        )
        .unwrap_err();
        assert!(!format!("{err:#}").contains("super-secret"));

        // Valid cookie succeeds, marked sensitive, redacted in Debug.
        let cfg = resolve_config(
            env_map(&[
                (ENV_CONFIG, path.to_str().unwrap()),
                (ENV_COOKIE, "canvas_session=abc; _csrf_token=xyz"),
            ]),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(cfg.auth_mode, AuthMode::SessionCookie);
        match cfg.auth.as_ref().unwrap() {
            AuthHeader::Cookie(hv) => assert!(hv.is_sensitive()),
            AuthHeader::Bearer(_) => panic!("expected Cookie header"),
        }
        let dbg = format!("{cfg:?}");
        assert!(!dbg.contains("abc"));
        assert!(!dbg.contains("xyz"));
        assert!(dbg.contains("redacted"));

        // `token` in file with auth_mode = "session_cookie" fails.
        let bad_path = write_config(
            dir.path(),
            r#"
auth_mode = "session_cookie"
token = "should-not-be-here"
"#,
        );
        assert!(
            resolve_config(
                env_map(&[
                    (ENV_CONFIG, bad_path.to_str().unwrap()),
                    (ENV_COOKIE, "canvas_session=abc"),
                ]),
                None,
                None,
                None,
            )
            .is_err()
        );
    }

    #[test]
    fn download_dir_relative_or_missing_does_not_fail_startup() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("nope");

        let rel_path = write_config(
            dir.path(),
            r#"
base_url = "https://canvas.example.edu"
token = "tok"
download_dir = "relative/downloads"
"#,
        );
        let cfg_rel = resolve_config(
            env_map(&[(ENV_CONFIG, rel_path.to_str().unwrap())]),
            None,
            None,
            None,
        )
        .unwrap();
        assert!(cfg_rel.download_dir.is_none());
        assert!(cfg_rel.download_dir_error.is_some());
        assert!(cfg_rel.require_download_dir().is_err());

        let missing_cfg = format!(
            "base_url = \"https://canvas.example.edu\"\ntoken = \"tok\"\ndownload_dir = \"{}\"\n",
            missing.to_string_lossy().replace('\\', "\\\\")
        );
        let miss_path = write_config(dir.path(), &missing_cfg);
        let cfg_miss = resolve_config(
            env_map(&[(ENV_CONFIG, miss_path.to_str().unwrap())]),
            None,
            None,
            None,
        )
        .unwrap();
        assert!(cfg_miss.download_dir.is_none());
        assert!(cfg_miss.download_dir_error.is_some());
    }
}
