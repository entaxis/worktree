//! Whether the command of a content filter would run a file of a tree.

use std::collections::BTreeSet;
use std::path::{Component, Path};

/// Whether `command`, which a shell runs in the root of the tree at `tree`, names a file of it.
///
/// `names` are the entries at the top of the tree. A command that cannot be read plainly counts as
/// one that does: a relative path, a path with `..`, and what a shell puts together itself (`$` and
/// the backtick). The word a command starts with is found on `PATH` when it is no path, so a file
/// of the same name in the tree is not what runs. The caller has to see to it that every entry of
/// `PATH` is absolute.
pub fn runs_file_of_tree(command: &str, tree: &Path, names: &BTreeSet<String>) -> bool {
    if command.contains(['$', '`']) {
        return true;
    }
    command
        .split(|character: char| {
            character.is_whitespace() || "'\"\\;&|()<>{}=,".contains(character)
        })
        .filter(|word| !word.is_empty())
        .enumerate()
        .any(|(place, word)| {
            if word.contains('/') {
                let path = Path::new(word);
                return !path.is_absolute()
                    || path.starts_with(tree)
                    || path
                        .components()
                        .any(|component| component == Component::ParentDir);
            }
            // An option can end with the file it names (`-fscript`).
            let of_tree = names.contains(word)
                || word.starts_with('-') && names.iter().any(|name| word.ends_with(name.as_str()));
            place > 0 && (of_tree || matches!(word, "." | ".."))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_that_names_a_file_of_the_tree_is_told_from_one_that_does_not() {
        let names = ["tools", "filter.sh", "tr"].map(str::to_owned).into();
        let runs = |command: &str| runs_file_of_tree(command, Path::new("/trees/one"), &names);
        for command in [
            "tools/clean",
            "./clean %f",
            "../clean",
            "sh tools/clean",
            "sh filter.sh",
            "sh 'filter.sh'",
            "sh -c filter.sh",
            "awk -ffilter.sh",
            "python tools",
            "node .",
            "cat|tools/clean",
            "x=filter.sh sh x",
            "/trees/one/tools/clean",
            "/usr/bin/../../trees/one/clean",
            "sh $PWD/clean",
            "sh `pwd`/clean",
            "run --config=filter.sh",
        ] {
            assert!(runs(command), "{command}");
        }
        for command in [
            "",
            "tr '[:lower:]' '[:upper:]'",
            "git-lfs clean -- %f",
            "git-lfs filter-process",
            "/usr/local/bin/clean %f",
            "/trees/one-more/clean",
            "sh /etc/filters/clean.sh",
        ] {
            assert!(!runs(command), "{command}");
        }
    }
}
