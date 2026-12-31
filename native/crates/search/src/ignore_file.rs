//! Port of services/search/common/ignoreFile.ts: one `.gitignore` read as globs, falling back to the one of the
//! folder above it.

use std::sync::Arc;

use files::glob::{self, Glob, Options};
use serde_json::Value;

#[cfg(test)]
mod tests;

pub struct IgnoreFile {
    /// The folder of the file, with a trailing `/`.
    location: String,
    parent: Option<Arc<IgnoreFile>>,
    ignore_case: bool,
    file_ignored: Glob,
    file_included: Glob,
    dir_ignored: Glob,
    dir_included: Glob,
}

impl IgnoreFile {
    pub fn new(contents: &str, location: &str, parent: Option<Arc<IgnoreFile>>, ignore_case: bool) -> Self {
        // Upstream throws on a trailing `\`, a Windows separator; on macOS it is part of a folder's name.
        let location = if location.ends_with('/') { location.to_string() } else { format!("{location}/") };
        let lines: Vec<&str> = contents.split('\n').map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')).collect();
        // Lines ending with `/` apply to folders only.
        let file_lines: Vec<&str> = lines.iter().copied().filter(|line| !line.ends_with('/')).collect();
        let expression = |lines: &[&str], negated: bool, trim_for_exclusions: bool| {
            let mut expression = serde_json::Map::new();
            for line in lines.iter().filter(|line| line.contains('!') == negated) {
                expression.insert(line_to_glob(&line.replace('!', ""), &location), Value::Bool(true));
            }
            glob::parse_expression(&expression, Options { trim_for_exclusions, ignore_case })
        };
        IgnoreFile {
            file_ignored: expression(&file_lines, false, true),
            // Upstream's "slight hack": a `!` anywhere makes the line a negation, which may reinclude too much.
            file_included: expression(&file_lines, true, false),
            dir_ignored: expression(&lines, false, true),
            dir_included: expression(&lines, true, false),
            location,
            parent,
            ignore_case,
        }
    }

    /// Whether a path is not ignored, its parent folders not checked: walking a tree, they were checked on the way down.
    pub fn is_path_included_in_traversal(&self, path: &str, is_dir: bool) -> bool {
        assert!(path.starts_with('/') && !path.ends_with('/'), "Unexpected path format, expected to begin with slash and end without. got:{path}");
        !self.is_path_ignored(path, is_dir)
    }

    /// Whether a path or one of its parent folders is ignored.
    pub fn is_arbitrary_path_ignored(&self, path: &str, is_dir: bool) -> bool {
        assert!(path.starts_with('/') && !path.ends_with('/'), "Unexpected path format, expected to begin with slash and end without. got:{path}");
        let segments: Vec<&str> = path.split('/').filter(|segment| !segment.is_empty()).collect();
        let mut walking_path = String::new();
        for (index, segment) in segments.iter().enumerate() {
            walking_path.push('/');
            walking_path.push_str(segment);
            let is_last = index == segments.len() - 1;
            if !self.is_path_included_in_traversal(&walking_path, if is_last { is_dir } else { true }) {
                return true;
            }
        }
        false
    }

    fn is_path_ignored(&self, path: &str, is_dir: bool) -> bool {
        let in_location = match self.ignore_case {
            true => path.get(..self.location.len()).is_some_and(|start| start.eq_ignore_ascii_case(&self.location)),
            false => path.starts_with(&self.location),
        };
        if !in_location {
            return false;
        }
        let dir_included = is_dir && self.dir_included.is_match(path);
        if is_dir && self.dir_ignored.is_match(path) && !dir_included {
            return true;
        }
        let file_included = self.file_included.is_match(path);
        if self.file_ignored.is_match(path) && !file_included {
            return true;
        }
        // A negation here overrides a pattern of a parent file, as in git.
        if dir_included || file_included {
            return false;
        }
        self.parent.as_ref().is_some_and(|parent| parent.is_path_ignored(path, is_dir))
    }
}

/// `gitignoreLineToGlob`: a line without an inner `/` matches at any depth, one with it from the file's folder.
fn line_to_glob(line: &str, location: &str) -> String {
    match line.find('/') {
        None => format!("**/{line}"),
        Some(index) if index == line.len() - 1 => format!("**/{line}"),
        Some(0) => format!("{location}{}", &line[1..]),
        Some(_) => format!("{location}{line}"),
    }
}
