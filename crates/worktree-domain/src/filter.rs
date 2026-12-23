//! What the command of a content filter may name.
//!
//! A shell runs the command in the root of a tree. Whether a word that is no path is a file there
//! is the business of whoever chose the command: a commit can hold a file of any name.

use std::path::{Component, Path, PathBuf};

/// The words of `command` as a shell sees them, split at everything that can part two of them.
fn words(command: &str) -> impl Iterator<Item = &str> {
    command
        .split(|character: char| {
            character.is_whitespace() || "'\"\\;&|()<>{}=,".contains(character)
        })
        .filter(|word| !word.is_empty())
}

/// The path `word` is when it holds a `/`. An option can have one attached (`-f/etc/rules`).
fn path(word: &str) -> Option<&Path> {
    let attached = word
        .strip_prefix('-')
        .and_then(|option| option.char_indices().nth(1).map(|(at, _)| &option[at..]))
        .filter(|rest| rest.starts_with('/'));
    word.contains('/')
        .then(|| Path::new(attached.unwrap_or(word)))
}

/// Why `command` cannot be the command of a filter, if it cannot: it has to start with an absolute
/// path, and no other word of it may be a relative path with a `/`. An empty one runs nothing.
pub fn filter_command_defect(command: &str) -> Option<&'static str> {
    let mut words = words(command);
    let first = words.next()?;
    if !first.starts_with('/') {
        return Some("it does not start with an absolute path");
    }
    words
        .filter_map(path)
        .any(|path| !path.is_absolute())
        .then_some("it names a relative path")
}

/// Whether an absolute path in `command` leads to something in the tree at `tree`, read as it is
/// written.
pub fn filter_names_tree(command: &str, tree: &Path) -> bool {
    words(command).filter_map(path).any(|path| {
        let mut plain = PathBuf::new();
        for component in path.components() {
            match component {
                Component::ParentDir => {
                    plain.pop();
                }
                Component::CurDir => {}
                other => plain.push(other),
            }
        }
        plain.starts_with(tree)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filter_starts_with_an_absolute_path_and_names_no_relative_one() {
        for command in [
            "tools/clean",
            "./clean %f",
            "git-lfs clean -- %f",
            "sh /etc/filters/clean.sh",
            "X=/bin/x sh",
            "~/bin/clean",
            "$HOME/bin/clean",
            "/bin/sh tools/clean",
            "/bin/sh ./clean",
            "/bin/sh ../clean",
            "/bin/sh 'tools/clean'",
            "/bin/sh -c 'cd tools; ./clean'",
            "/bin/sh $PWD/clean",
            "/bin/awk -ftools/clean.awk",
            "/bin/run --config=tools/clean.toml",
            "/bin/cat|tools/clean",
        ] {
            assert!(filter_command_defect(command).is_some(), "{command}");
        }
        for command in [
            "",
            "/usr/bin/tr '[:lower:]' '[:upper:]'",
            "/usr/bin/git-lfs clean -- %f",
            "'/opt/filter' process",
            "/bin/sh clean.sh",
            "/bin/sh /etc/filters/clean.sh",
            "/bin/awk -f/etc/clean.awk",
            "/bin/run --config=/etc/clean.toml",
            "/bin/cat | /bin/cat",
        ] {
            assert_eq!(filter_command_defect(command), None, "{command}");
        }
    }

    #[test]
    fn a_path_into_the_tree_is_told_from_one_beside_it() {
        let tree = Path::new("/trees/one");
        for command in [
            "/trees/one/tools/clean",
            "/bin/sh /trees/one/clean",
            "/bin/awk -f/trees/one/clean.awk",
            "/bin/sh /trees/two/../one/clean",
        ] {
            assert!(filter_names_tree(command, tree), "{command}");
        }
        for command in ["", "/bin/cat one", "/trees/one-more/clean", "/trees/two/x"] {
            assert!(!filter_names_tree(command, tree), "{command}");
        }
    }
}
