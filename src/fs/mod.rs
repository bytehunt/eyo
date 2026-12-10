pub mod archive;
pub mod cache;
mod entry;
pub mod git;
mod kind;
mod path;
mod sort;
pub mod walk;

use std::path::{Path, PathBuf};

pub use cache::Cache;
pub use entry::Entry;
pub use kind::Kind;
pub use path::{data_dir, distance, explain, normalize, pretty};
pub use sort::{Order, SortKey, natural};

/// A listed directory, or the loose files named on the command line.
pub struct Group {
    pub title: Option<PathBuf>,
    pub entries: Vec<Entry>,
}

impl Group {
    pub fn collect(paths: &[PathBuf], all: bool, order: Order) -> (Vec<Self>, bool) {
        let mut ok = true;
        let mut loose = Vec::new();
        let mut dirs = Vec::new();
        let mut fail = |path: &Path, e: std::io::Error| {
            eprintln!("eyo: {}", explain(path, &e));
            ok = false;
        };

        for path in paths {
            match std::fs::metadata(path) {
                Ok(meta) if meta.is_dir() => match list(path, all) {
                    Ok(mut entries) => {
                        order.sort(&mut entries);
                        dirs.push(Self { title: Some(path.clone()), entries });
                    }
                    Err(e) => fail(path, e),
                },
                Ok(_) => loose.push(Entry::new(path.clone(), path.display().to_string())),
                Err(e) => fail(path, e),
            }
        }

        let loose = (!loose.is_empty()).then(|| {
            order.sort(&mut loose);
            Self { title: None, entries: loose }
        });
        (loose.into_iter().chain(dirs).collect(), ok)
    }

    /// `ls -d`: the paths themselves as one group, folders included.
    pub fn themselves(paths: &[PathBuf], order: Order) -> (Vec<Self>, bool) {
        let mut ok = true;
        let mut entries: Vec<Entry> = paths
            .iter()
            .filter(|path| match std::fs::symlink_metadata(path) {
                Ok(_) => true,
                Err(e) => {
                    eprintln!("eyo: {}", explain(path, &e));
                    ok = false;
                    false
                }
            })
            .map(|path| Entry::new(path.clone(), path.display().to_string()))
            .collect();
        order.sort(&mut entries);
        (vec![Self { title: None, entries }], ok)
    }

    /// `ls -R`: each folder followed by every folder below it, without following links.
    pub fn below(paths: &[PathBuf], all: bool) -> Vec<PathBuf> {
        fn walk(dir: &Path, all: bool, out: &mut Vec<PathBuf>) {
            out.push(dir.to_path_buf());
            let Ok(read) = std::fs::read_dir(dir) else { return };
            let mut subs: Vec<(String, PathBuf)> = read
                .filter_map(Result::ok)
                .filter(|d| d.file_type().is_ok_and(|t| t.is_dir()))
                .map(|d| (d.file_name().to_string_lossy().into_owned(), d.path()))
                .filter(|(name, _)| all || !name.starts_with('.'))
                .collect();
            subs.sort_by(|a, b| natural(&a.0, &b.0));
            for (_, sub) in subs {
                walk(&sub, all, out);
            }
        }
        let mut out = Vec::new();
        for path in paths {
            if path.is_dir() {
                walk(path, all, &mut out);
            } else {
                out.push(path.clone());
            }
        }
        out
    }

    pub fn title(&self) -> String {
        self.title.as_deref().map_or_else(|| "files".to_owned(), pretty)
    }
}

pub fn list(dir: &Path, all: bool) -> std::io::Result<Vec<Entry>> {
    Ok(std::fs::read_dir(dir)?
        .filter_map(Result::ok)
        .filter_map(|d| {
            let name = d.file_name().to_string_lossy().into_owned();
            (all || !name.starts_with('.')).then(|| Entry::new(d.path(), name))
        })
        .collect())
}
