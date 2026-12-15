//! Group only for display. Renaming a project never changes its directory.
use super::{QuickTarget, folder_name};
use crate::i18n::tr;
use mojipad_core::scm::Repo;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

type Row = (String, String, QuickTarget);

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) enum Group {
    Name(String),
    Worktrees(PathBuf),
}

impl Group {
    pub(super) fn label(&self) -> String {
        match self {
            Self::Name(prefix) => format!("{prefix}/"),
            Self::Worktrees(root) => format!("{} · {}", folder_name(root), tr("工作树", "Worktrees")),
        }
    }
}

#[derive(Clone)]
pub(super) enum Item {
    Header(Group, usize),
    Project(usize),
}

pub(super) fn worktrees(paths: Vec<PathBuf>) -> HashMap<PathBuf, PathBuf> {
    let mut roots = HashMap::new();
    for path in paths {
        if path.join(".git").is_file()
            && let Some(main) = Repo::of(&path).and_then(|repo| repo.main_worktree())
        {
            roots.insert(main.clone(), main.clone());
            roots.insert(path, main);
        }
    }
    roots
}

// Keep the switcher's order, including open windows and recent projects.
// Place each group where its first member would have appeared.
pub(super) fn grouped(rows: &[Row], roots: &HashMap<PathBuf, PathBuf>, expanded: &BTreeSet<Group>) -> Vec<Item> {
    let mut members = HashMap::<Group, Vec<usize>>::new();
    let mut order = Vec::new();
    for (i, (name, _, target)) in rows.iter().enumerate() {
        let QuickTarget::Project(path) = target else { continue };
        let group = roots.get(path).cloned().map(Group::Worktrees).or_else(|| {
            let (prefix, leaf) = name.rsplit_once('/')?;
            (!prefix.is_empty() && !leaf.is_empty()).then(|| Group::Name(prefix.to_owned()))
        });
        if let Some(group) = group {
            let indices = members.entry(group.clone()).or_default();
            if indices.is_empty() {
                order.push(Item::Header(group, 0));
            }
            indices.push(i);
        } else {
            order.push(Item::Project(i));
        }
    }
    let mut result = Vec::new();
    for item in order {
        if let Item::Header(group, _) = item {
            let indices = &members[&group];
            if indices.len() == 1 && matches!(group, Group::Name(_)) {
                result.push(Item::Project(indices[0]));
                continue;
            }
            result.push(Item::Header(group.clone(), indices.len()));
            if expanded.contains(&group) {
                result.extend(indices.iter().copied().map(Item::Project));
            }
        } else {
            result.push(item);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_by_repo_before_name_and_keep_the_original_indices() {
        let project = |name: &str, path: &str| (name.to_string(), String::new(), QuickTarget::Project(path.into()));
        let rows = [project("go/base", "main"), project("go/api", "api"), project("web/ui", "ui"), project("go/review", "wt")];
        let root = PathBuf::from("main");
        let roots = HashMap::from([(root.clone(), root.clone()), ("wt".into(), root.clone())]);
        let items = grouped(&rows, &roots, &BTreeSet::from([Group::Worktrees(root)]));
        assert!(matches!(items.as_slice(), [
            Item::Header(Group::Worktrees(_), 2), Item::Project(0), Item::Project(3), Item::Project(1), Item::Project(2)
        ]));
    }
}
