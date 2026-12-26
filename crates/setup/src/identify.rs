use flake_updater_contracts::config::{Selection, TargetKind};
use flake_updater_contracts::state::Search;
use flake_updater_git::Repository;
use flake_updater_nix::{NixTools, in_closure, installable, out_path, source_path};

/// First 3 candidates only, per "Finding the running commit".
const RESULT_CANDIDATES: usize = 3;

/// Finds the commit that produced `toplevel`, per "Finding the running commit".
/// An error in any step counts as no proof and never fails the search.
pub fn identify(
    tools: &NixTools,
    repository: &Repository,
    selection: &Selection,
    kind: TargetKind,
    toplevel: &str,
    built_at: Option<i64>,
    previous: Option<&Search>,
) -> (Option<String>, Search) {
    let candidates = repository.candidates(built_at).unwrap_or_default();
    let newest = candidates.first().cloned().unwrap_or_default();
    let search = Search {
        toplevel: toplevel.to_string(),
        newest,
    };

    if candidates.is_empty() {
        return (None, search);
    }

    let same_toplevel = previous.is_some_and(|previous| previous.toplevel == toplevel);
    let same_search =
        same_toplevel && previous.is_some_and(|previous| previous.newest == search.newest);

    if !same_search
        && let Some(found) = compare_source_trees(tools, repository, &candidates, toplevel)
    {
        return (Some(found), search);
    }

    if !same_toplevel
        && let Some(found) =
            compare_results(tools, repository, selection, kind, &candidates, toplevel)
    {
        return (Some(found), search);
    }

    (None, search)
}

fn compare_source_trees(
    tools: &NixTools,
    repository: &Repository,
    candidates: &[String],
    toplevel: &str,
) -> Option<String> {
    let mut paths = Vec::new();
    let mut owners = Vec::new();
    for candidate in candidates {
        let flake_url = repository.flake_url(candidate);
        if let Ok(path) = source_path(tools, &flake_url) {
            paths.push(path);
            owners.push(candidate.clone());
        }
    }
    if paths.is_empty() {
        return None;
    }
    let hits = in_closure(tools, toplevel, &paths).ok()?;
    owners
        .into_iter()
        .zip(hits)
        .find(|(_, hit)| *hit)
        .map(|(candidate, _)| candidate)
}

fn compare_results(
    tools: &NixTools,
    repository: &Repository,
    selection: &Selection,
    kind: TargetKind,
    candidates: &[String],
    toplevel: &str,
) -> Option<String> {
    candidates
        .iter()
        .take(RESULT_CANDIDATES)
        .find(|candidate| {
            let flake_url = repository.flake_url(candidate);
            let target = installable(&flake_url, kind, &selection.configuration);
            out_path(tools, &target)
                .map(|path| path == toplevel)
                .unwrap_or(false)
        })
        .cloned()
}
