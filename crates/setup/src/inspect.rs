use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use flake_updater_contracts::config::{Config, Selection, TargetKind};
use flake_updater_contracts::state::{SetupError, SetupOutcome};
use flake_updater_git::{GitError, Repository, command, run};
use flake_updater_nix::{NixTools, configurations};

use crate::discover::Places;

const LOCAL_TIMEOUT: Duration = Duration::from_secs(10);
const REMOTE_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_PATH_BYTES: usize = 4096;

/// Where to read `remote.*` and `branch.*` from: a normal checkout the caller
/// owns, or a root-owned folder's config file read directly, per "Owned by
/// root" in "Checking the choice".
enum ConfigSource {
    Checkout(PathBuf),
    RootFile(String),
}

#[derive(Debug, PartialEq)]
struct Resolved {
    checkout: Option<PathBuf>,
    flake_dir: Option<String>,
    remote: Option<String>,
    branch: String,
}

/// The configuration name when it can be known without reading the flake.
fn known_configuration(config: &Config) -> Option<String> {
    if let Some(configuration) = &config.configuration {
        return Some(configuration.clone());
    }
    match crate::default_names(config).as_slice() {
        [name] => Some(name.clone()),
        _ => None,
    }
}

/// The default branch git recorded when the checkout was cloned, read
/// locally without touching the network.
fn recorded_default_branch(checkout: &Path, env: &[(String, String)]) -> Option<String> {
    let mut cmd = command(checkout, env);
    cmd.args(["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"]);
    let out = run(cmd, LOCAL_TIMEOUT).ok()?;
    out.trim()
        .strip_prefix("refs/remotes/origin/")
        .map(str::to_string)
        .filter(|name| !name.is_empty())
}

/// Implements "Checking the choice". `path` empty means the folder or remote
/// from `config`; an option that is set always replaces the derived value.
pub fn inspect(
    tools: &NixTools,
    state_dir: &Path,
    places: &Places,
    config: &Config,
    path: &str,
    configuration: &str,
) -> Result<SetupOutcome, SetupError> {
    let resolved = resolve(places, config, path, &tools.env)?;

    if config.preset()
        && let Some(configuration) = known_configuration(config)
    {
        return Ok(SetupOutcome::Ready(Selection {
            checkout: resolved.checkout,
            remote: resolved.remote,
            branch: resolved.branch,
            flake_dir: resolved.flake_dir,
            configuration,
            preset: config.preset(),
        }));
    }

    let mut selection = Selection {
        checkout: resolved.checkout,
        remote: resolved.remote,
        branch: resolved.branch,
        flake_dir: resolved.flake_dir,
        configuration: String::new(),
        preset: config.preset(),
    };

    let repository = Repository::new(state_dir, &selection, &tools.env);
    let tip = repository
        .refresh()
        .map_err(|error| map_refresh_error(&error, &selection.branch))?;

    // Read the configuration names through the mirror, never the checkout:
    // the checkout may be behind the remote and not have `tip`'s objects.
    let mirror_selection = Selection {
        checkout: None,
        remote: selection.remote.clone(),
        branch: selection.branch.clone(),
        flake_dir: selection.flake_dir.clone(),
        configuration: String::new(),
        preset: false,
    };
    let mirror_repository = Repository::new(state_dir, &mirror_selection, &tools.env);
    let flake_url = mirror_repository.flake_url(&tip);

    let names = configurations(tools, &flake_url, config.kind).map_err(|error| {
        SetupError::Invalid(format!(
            "The flake could not be read.\n{}",
            last_line(&error.0)
        ))
    })?;
    if names.is_empty() {
        let text = match config.kind {
            TargetKind::Nixos => "This flake has no NixOS configurations.",
            TargetKind::HomeManager => "This flake has no Home Manager configurations.",
        };
        return Err(SetupError::Invalid(text.to_string()));
    }

    let wanted = if !configuration.is_empty() {
        Some(configuration.to_string())
    } else {
        let expected = match &config.configuration {
            Some(name) => vec![name.clone()],
            None => crate::default_names(config),
        };
        expected.into_iter().find(|name| names.contains(name))
    };

    let chosen = match wanted {
        Some(name) if names.contains(&name) => name,
        // Home Manager allows two possible names, so no match is an error
        // naming the option, never a question.
        _ if config.kind == TargetKind::HomeManager
            && config.preset()
            && config.configuration.is_none() =>
        {
            let expected = crate::default_names(config);
            return Err(SetupError::Invalid(format!(
                "This flake has no configuration called {} or {}. Set services.flake-updater.settings.configuration to one of: {}.",
                expected[0],
                expected[1],
                names.join(", ")
            )));
        }
        _ => {
            return Ok(SetupOutcome::PickConfiguration {
                path: path.to_string(),
                names,
            });
        }
    };

    selection.configuration = chosen;
    Ok(SetupOutcome::Ready(selection))
}

fn resolve(
    places: &Places,
    config: &Config,
    path: &str,
    env: &[(String, String)],
) -> Result<Resolved, SetupError> {
    if path.is_empty() {
        if let Some(checkout) = &config.checkout {
            let display = checkout.to_string_lossy().into_owned();
            return resolve_folder(config, &display, checkout.clone(), env);
        }
        if let Some(remote) = &config.remote {
            return resolve_remote_only(config, remote.clone(), env);
        }
        return Err(SetupError::Invalid(
            "No folder or remote is configured.".to_string(),
        ));
    }

    let expanded = expand_tilde(&places.home, path);
    resolve_folder(config, path, expanded, env)
}

fn expand_tilde(home: &Path, path: &str) -> PathBuf {
    if path == "~" {
        home.to_path_buf()
    } else if let Some(rest) = path.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(path)
    }
}

/// Who owns the folder being inspected. Kept as an explicit parameter of
/// `resolve_with_ownership` (rather than detected inline) so tests can drive
/// the root-owned and other-owner branches without a real root folder.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ownership {
    User,
    Root,
    Other,
}

fn ownership_of(path: &Path) -> Ownership {
    let uid = std::fs::metadata(path)
        .map(|meta| meta.uid())
        .unwrap_or(u32::MAX);
    if uid == current_uid() {
        Ownership::User
    } else if uid == 0 {
        Ownership::Root
    } else {
        Ownership::Other
    }
}

fn current_uid() -> u32 {
    std::fs::metadata("/proc/self")
        .map(|meta| meta.uid())
        .unwrap_or(u32::MAX)
}

fn resolve_folder(
    config: &Config,
    display: &str,
    expanded: PathBuf,
    env: &[(String, String)],
) -> Result<Resolved, SetupError> {
    let text = expanded.to_string_lossy();
    let valid = expanded.is_absolute()
        && text.len() <= MAX_PATH_BYTES
        && !text.chars().any(char::is_control)
        && expanded.is_dir();
    if !valid {
        return Err(SetupError::Invalid(format!("{display} is not a folder.")));
    }
    let ownership = ownership_of(&expanded);
    resolve_with_ownership(config, display, expanded, ownership, env)
}

fn resolve_with_ownership(
    config: &Config,
    display: &str,
    path: PathBuf,
    ownership: Ownership,
    env: &[(String, String)],
) -> Result<Resolved, SetupError> {
    match ownership {
        Ownership::User => resolve_user_owned(config, display, path, env),
        Ownership::Root => resolve_root_owned(config, display, path, env),
        Ownership::Other => Err(SetupError::Invalid(format!(
            "{display} belongs to another user."
        ))),
    }
}

fn resolve_user_owned(
    config: &Config,
    display: &str,
    path: PathBuf,
    env: &[(String, String)],
) -> Result<Resolved, SetupError> {
    let toplevel_text = git_text(&path, &["rev-parse", "--show-toplevel"], env)
        .map_err(|_| SetupError::Invalid(format!("{display} is not a git repository.")))?;
    let toplevel = canonical(Path::new(toplevel_text.trim()));
    let given = canonical(&path);

    let flake_dir = match &config.flake_dir {
        Some(dir) => Some(dir.clone()),
        None => derive_flake_dir(&toplevel, &given),
    };

    let relative_flake_nix = match &flake_dir {
        Some(dir) => format!("{dir}/flake.nix"),
        None => "flake.nix".to_string(),
    };
    git_text(
        &toplevel,
        &["cat-file", "-e", &format!("HEAD:{relative_flake_nix}")],
        env,
    )
    .map_err(|_| SetupError::Invalid(format!("{display} has no committed flake.nix.")))?;

    let source = ConfigSource::Checkout(toplevel.clone());
    let current_branch = abbrev_ref_head(&toplevel, env);
    let branch = resolve_branch(config, &source, current_branch.as_deref(), env)?;

    Ok(Resolved {
        checkout: Some(toplevel),
        flake_dir,
        remote: config.remote.clone(),
        branch,
    })
}

fn resolve_root_owned(
    config: &Config,
    display: &str,
    path: PathBuf,
    env: &[(String, String)],
) -> Result<Resolved, SetupError> {
    let git_config = path.join(".git/config");
    let head_file = path.join(".git/HEAD");
    if !git_config.is_file() || !head_file.is_file() {
        return Err(SetupError::Invalid(format!(
            "{display} is not a git repository."
        )));
    }
    let source = ConfigSource::RootFile(git_config.to_string_lossy().into_owned());

    let current_branch = read_head_branch(&head_file);
    let branch = resolve_branch(config, &source, current_branch.as_deref(), env)?;

    let remote = match &config.remote {
        Some(remote) => remote.clone(),
        None => find_remote_url(&source, Some(&branch), env).ok_or_else(no_remote_error)?,
    };

    Ok(Resolved {
        checkout: None,
        flake_dir: config.flake_dir.clone(),
        remote: Some(remote),
        branch,
    })
}

fn resolve_remote_only(
    config: &Config,
    remote: String,
    env: &[(String, String)],
) -> Result<Resolved, SetupError> {
    let branch = match &config.branch {
        Some(branch) => branch.clone(),
        None => default_branch_via_ls_remote(&remote, env)?,
    };
    Ok(Resolved {
        checkout: None,
        flake_dir: config.flake_dir.clone(),
        remote: Some(remote),
        branch,
    })
}

fn resolve_branch(
    config: &Config,
    source: &ConfigSource,
    current: Option<&str>,
    env: &[(String, String)],
) -> Result<String, SetupError> {
    if let Some(branch) = &config.branch {
        return Ok(branch.clone());
    }
    // With a wiped root, the checked out feature branch would otherwise be
    // followed instead of the remote's default.
    if config.checkout.is_some()
        && config.remote.is_none()
        && let ConfigSource::Checkout(checkout) = source
        && let Some(branch) = recorded_default_branch(checkout, env)
    {
        return Ok(branch);
    }
    if let Some(name) = current
        && tracks_same_name(source, name, env)
    {
        return Ok(name.to_string());
    }
    let url = match &config.remote {
        Some(remote) => remote.clone(),
        None => find_remote_url(source, current, env).ok_or_else(no_remote_error)?,
    };
    default_branch_via_ls_remote(&url, env)
}

fn no_remote_error() -> SetupError {
    SetupError::Invalid(
        "This repository has no remote, so there is nothing to compare with.".to_string(),
    )
}

fn tracks_same_name(source: &ConfigSource, name: &str, env: &[(String, String)]) -> bool {
    let expected = format!("refs/heads/{name}");
    let merge = config_get(source, &format!("branch.{name}.merge"), env);
    let remote = config_get(source, &format!("branch.{name}.remote"), env);
    merge.as_deref() == Some(expected.as_str()) && remote.is_some()
}

fn find_remote_url(
    source: &ConfigSource,
    tracking_branch: Option<&str>,
    env: &[(String, String)],
) -> Option<String> {
    if let Some(branch) = tracking_branch
        && let Some(remote_name) = config_get(source, &format!("branch.{branch}.remote"), env)
        && let Some(url) = config_get(source, &format!("remote.{remote_name}.url"), env)
    {
        return Some(url);
    }
    if let Some(url) = config_get(source, "remote.origin.url", env) {
        return Some(url);
    }
    let remotes = config_get_regexp(source, r"^remote\..*\.url$", env);
    if remotes.len() == 1 {
        Some(remotes[0].1.clone())
    } else {
        None
    }
}

/// Tries `url`, then once over https when it is an ssh or scp-style URL
/// without an explicit port, per the Git rules' fetch fallback. The git
/// crate's own `https_fallback` is `pub(crate)` and not exported, so the
/// same small rule is duplicated here.
fn default_branch_via_ls_remote(url: &str, env: &[(String, String)]) -> Result<String, SetupError> {
    match ls_remote_symref_head(url, env) {
        Ok(output) => parse_symref_head(&output)
            .ok_or_else(|| SetupError::Offline("The remote could not be reached.".to_string())),
        Err(first_error) => {
            if let Some(https_url) = https_fallback(url)
                && let Ok(output) = ls_remote_symref_head(&https_url, env)
                && let Some(branch) = parse_symref_head(&output)
            {
                return Ok(branch);
            }
            Err(SetupError::Offline(format!(
                "The remote could not be reached.\n{}",
                first_error.0
            )))
        }
    }
}

fn ls_remote_symref_head(url: &str, env: &[(String, String)]) -> Result<String, GitError> {
    let mut cmd = command(Path::new("/"), env);
    // `--` stops option parsing, so a foreign `.git/config` whose
    // `remote.*.url` looks like an option (e.g. `--upload-pack=<command>`)
    // is never read as one.
    cmd.args(["ls-remote", "--symref", "--", url, "HEAD"]);
    run(cmd, REMOTE_TIMEOUT)
}

/// `https://<host>/<path>` for an ssh or scp-style URL without an explicit
/// port, else `None`. Mirrors `flake_updater_git::mirror::https_fallback`.
fn https_fallback(url: &str) -> Option<String> {
    if let Some(rest) = url.strip_prefix("ssh://") {
        let (authority, path) = rest.split_once('/')?;
        let host = authority.rsplit('@').next().unwrap_or(authority);
        if host.contains(':') {
            return None;
        }
        Some(format!("https://{host}/{path}"))
    } else if !url.contains("://") && url.contains(':') {
        let (authority, path) = url.split_once(':')?;
        if authority.is_empty() || authority.contains('/') {
            return None;
        }
        let host = authority.rsplit('@').next().unwrap_or(authority);
        Some(format!("https://{host}/{path}"))
    } else {
        None
    }
}

fn parse_symref_head(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let rest = line.strip_prefix("ref: ")?;
        let (reference, suffix) = rest.split_once('\t')?;
        (suffix == "HEAD")
            .then(|| reference.strip_prefix("refs/heads/"))
            .flatten()
            .map(str::to_string)
    })
}

fn derive_flake_dir(toplevel: &Path, given: &Path) -> Option<String> {
    if given == toplevel {
        return None;
    }
    given
        .strip_prefix(toplevel)
        .ok()
        .map(|rel| rel.to_string_lossy().into_owned())
        .filter(|rel| !rel.is_empty())
}

fn abbrev_ref_head(dir: &Path, env: &[(String, String)]) -> Option<String> {
    let name = git_text(dir, &["rev-parse", "--abbrev-ref", "HEAD"], env).ok()?;
    let name = name.trim();
    (!name.is_empty() && name != "HEAD").then(|| name.to_string())
}

fn read_head_branch(head_file: &Path) -> Option<String> {
    let text = std::fs::read_to_string(head_file).ok()?;
    text.trim()
        .strip_prefix("ref: refs/heads/")
        .map(str::to_string)
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn git_text(dir: &Path, args: &[&str], env: &[(String, String)]) -> Result<String, GitError> {
    let mut cmd = command(dir, env);
    cmd.args(args);
    run(cmd, LOCAL_TIMEOUT)
}

fn config_args(source: &ConfigSource) -> (PathBuf, Vec<String>) {
    match source {
        ConfigSource::Checkout(dir) => (dir.clone(), vec!["config".to_string()]),
        ConfigSource::RootFile(file) => (
            PathBuf::from("/"),
            vec!["config".to_string(), "--file".to_string(), file.clone()],
        ),
    }
}

fn config_get(source: &ConfigSource, key: &str, env: &[(String, String)]) -> Option<String> {
    let (dir, mut args) = config_args(source);
    args.push("--get".to_string());
    args.push(key.to_string());
    let mut cmd = command(&dir, env);
    cmd.args(args.iter().map(String::as_str));
    run(cmd, LOCAL_TIMEOUT)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn config_get_regexp(
    source: &ConfigSource,
    pattern: &str,
    env: &[(String, String)],
) -> Vec<(String, String)> {
    let (dir, mut args) = config_args(source);
    args.push("--get-regexp".to_string());
    args.push(pattern.to_string());
    let mut cmd = command(&dir, env);
    cmd.args(args.iter().map(String::as_str));
    match run(cmd, LOCAL_TIMEOUT) {
        Ok(text) => text
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        Err(_) => Vec::new(),
    }
}

fn map_refresh_error(error: &GitError, branch: &str) -> SetupError {
    if error.0.contains("couldn't find remote ref") {
        SetupError::Invalid(format!("The remote has no branch {branch}."))
    } else {
        SetupError::Offline(format!("The remote could not be reached.\n{}", error.0))
    }
}

fn last_line(text: &str) -> &str {
    text.lines().next_back().unwrap_or(text).trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nixos_config() -> Config {
        Config::from_json(r#"{"kind":"nixos"}"#).unwrap()
    }

    #[test]
    fn other_owner_is_rejected_without_touching_the_filesystem() {
        let config = nixos_config();
        let result = resolve_with_ownership(
            &config,
            "/etc/nixos",
            PathBuf::from("/etc/nixos"),
            Ownership::Other,
            &[],
        );
        assert_eq!(
            result,
            Err(SetupError::Invalid(
                "/etc/nixos belongs to another user.".to_string()
            ))
        );
    }

    #[test]
    fn root_owned_without_a_git_directory_is_invalid() {
        let tmp = tempfile::tempdir().unwrap();
        let config = nixos_config();
        let display = tmp.path().to_string_lossy().into_owned();
        let result = resolve_with_ownership(
            &config,
            &display,
            tmp.path().to_path_buf(),
            Ownership::Root,
            &[],
        );
        assert_eq!(
            result,
            Err(SetupError::Invalid(format!(
                "{display} is not a git repository."
            )))
        );
    }

    #[test]
    fn root_owned_reads_remote_and_branch_from_the_config_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dot_git = tmp.path().join(".git");
        std::fs::create_dir_all(&dot_git).unwrap();
        std::fs::write(
            dot_git.join("config"),
            "[remote \"origin\"]\n\turl = https://example.invalid/repo.git\n\
             [branch \"main\"]\n\tremote = origin\n\tmerge = refs/heads/main\n",
        )
        .unwrap();
        std::fs::write(dot_git.join("HEAD"), "ref: refs/heads/main\n").unwrap();

        let config = nixos_config();
        let display = tmp.path().to_string_lossy().into_owned();
        let resolved = resolve_with_ownership(
            &config,
            &display,
            tmp.path().to_path_buf(),
            Ownership::Root,
            &[],
        )
        .unwrap();
        assert_eq!(resolved.checkout, None);
        assert_eq!(resolved.branch, "main");
        assert_eq!(
            resolved.remote,
            Some("https://example.invalid/repo.git".to_string())
        );
        assert_eq!(resolved.flake_dir, None);
    }

    #[test]
    fn root_owned_without_a_remote_is_invalid() {
        let tmp = tempfile::tempdir().unwrap();
        let dot_git = tmp.path().join(".git");
        std::fs::create_dir_all(&dot_git).unwrap();
        std::fs::write(dot_git.join("config"), "").unwrap();
        std::fs::write(dot_git.join("HEAD"), "ref: refs/heads/main\n").unwrap();

        let config = nixos_config();
        let display = tmp.path().to_string_lossy().into_owned();
        let result = resolve_with_ownership(
            &config,
            &display,
            tmp.path().to_path_buf(),
            Ownership::Root,
            &[],
        );
        assert_eq!(
            result,
            Err(SetupError::Invalid(
                "This repository has no remote, so there is nothing to compare with.".to_string()
            ))
        );
    }

    #[test]
    fn https_fallback_derives_from_ssh_scheme_url_without_a_port() {
        assert_eq!(
            https_fallback("ssh://git@example.com/owner/repo.git"),
            Some("https://example.com/owner/repo.git".to_string())
        );
    }

    #[test]
    fn https_fallback_derives_from_scp_style_url() {
        assert_eq!(
            https_fallback("git@example.com:owner/repo.git"),
            Some("https://example.com/owner/repo.git".to_string())
        );
    }

    #[test]
    fn https_fallback_skips_ssh_scheme_url_with_an_explicit_port() {
        assert_eq!(
            https_fallback("ssh://git@example.com:2222/owner/repo.git"),
            None
        );
    }

    #[test]
    fn https_fallback_skips_urls_that_are_already_http_or_a_local_path() {
        assert_eq!(https_fallback("https://example.com/owner/repo.git"), None);
        assert_eq!(https_fallback("/home/user/repo"), None);
        assert_eq!(https_fallback("file:///home/user/repo"), None);
    }

    /// A foreign (here: root-owned) repository's `remote.origin.url` is not
    /// trusted input. Without `--` before it, a value shaped like
    /// `--upload-pack=<command>` is read by git as an option and the named
    /// command is executed.
    #[test]
    fn a_remote_url_shaped_like_an_option_is_never_executed() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let marker = tmp.path().join("marker.log");
        let script = tmp.path().join("fake-upload-pack");
        std::fs::write(
            &script,
            format!("#!/bin/sh\necho called >> {}\nexit 1\n", marker.display()),
        )
        .unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let dot_git = tmp.path().join(".git");
        std::fs::create_dir_all(&dot_git).unwrap();
        std::fs::write(
            dot_git.join("config"),
            format!(
                "[remote \"origin\"]\n\turl = --upload-pack={}\n",
                script.display()
            ),
        )
        .unwrap();
        std::fs::write(dot_git.join("HEAD"), "ref: refs/heads/main\n").unwrap();

        let config = nixos_config();
        let display = tmp.path().to_string_lossy().into_owned();
        let _ = resolve_with_ownership(
            &config,
            &display,
            tmp.path().to_path_buf(),
            Ownership::Root,
            &[],
        );

        assert!(
            !marker.exists(),
            "the remote URL was parsed as an option and its command was run"
        );
    }
}
