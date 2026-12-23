use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use geodukt_core::incremental::hash_bytes;
use geodukt_core::manifest::Manifest;

// both lengths and the character rule match caller_directory_name in geolang
const READABLE_SUBJECT_LENGTH: usize = 64;
const SUBJECT_DIGEST_LENGTH: usize = 32;
const UNSAFE_SUBJECT_CHARACTER_REPLACEMENT: char = '_';

pub fn caller_directory_name(subject: &str) -> String {
    let readable: String = subject
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
                character
            } else {
                UNSAFE_SUBJECT_CHARACTER_REPLACEMENT
            }
        })
        .take(READABLE_SUBJECT_LENGTH)
        .collect();
    let digest = hash_bytes(subject.as_bytes());
    format!("{readable}-{}", &digest[..SUBJECT_DIGEST_LENGTH])
}

fn canonicalize_roots(kind: &str, roots: &[PathBuf]) -> std::io::Result<Vec<PathBuf>> {
    roots
        .iter()
        .map(|root| {
            root.canonicalize().map_err(|error| {
                std::io::Error::new(
                    error.kind(),
                    format!("{kind} '{}': {error}", root.display()),
                )
            })
        })
        .collect()
}

#[derive(Debug, Clone, Default)]
pub struct CallerRoots {
    caller_roots: Vec<PathBuf>,
    shared_source_roots: Vec<PathBuf>,
}

impl CallerRoots {
    pub fn new(caller_roots: &[PathBuf], shared_source_roots: &[PathBuf]) -> std::io::Result<Self> {
        let caller_roots = canonicalize_roots("caller root", caller_roots)?;
        let shared_source_roots = canonicalize_roots("shared source root", shared_source_roots)?;
        for shared in &shared_source_roots {
            if let Some(caller_root) = caller_roots
                .iter()
                .find(|root| root.starts_with(shared) || shared.starts_with(root))
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!(
                        "shared source root '{}' overlaps caller root '{}'",
                        shared.display(),
                        caller_root.display()
                    ),
                ));
            }
        }
        Ok(Self {
            caller_roots,
            shared_source_roots,
        })
    }

    pub fn confine(
        &self,
        manifest: &mut Manifest,
        subject: Option<&str>,
    ) -> Result<(), (StatusCode, String)> {
        if self.caller_roots.is_empty() {
            return Ok(());
        }
        let Some(subject) = subject else {
            return Err((
                StatusCode::UNAUTHORIZED,
                "a verified caller is required to run a manifest that names files".to_string(),
            ));
        };
        let directory_name = caller_directory_name(subject);
        let sink_directories: Vec<PathBuf> = self
            .caller_roots
            .iter()
            .map(|root| root.join(&directory_name))
            .collect();
        let source_directories = [&sink_directories[..], &self.shared_source_roots].concat();

        let sources = manifest.source.iter_mut().map(|source| {
            (
                "source",
                &source.name,
                &mut source.path,
                &source_directories,
            )
        });
        let sinks = manifest
            .sink
            .iter_mut()
            .map(|sink| ("sink", &sink.name, &mut sink.path, &sink_directories));
        for (kind, name, path, allowed_directories) in sources.chain(sinks) {
            let confined = resolve(Path::new(path.as_str()))
                .filter(|resolved| {
                    allowed_directories
                        .iter()
                        .any(|directory| resolved.starts_with(directory))
                })
                .and_then(|resolved| resolved.into_os_string().into_string().ok())
                .ok_or_else(|| {
                    (
                        StatusCode::FORBIDDEN,
                        format!(
                            "{kind} '{name}' names '{path}', which is outside your own directory"
                        ),
                    )
                })?;
            // the run opens the path that was checked, not the given one resolved again
            *path = confined;
        }
        Ok(())
    }
}

// a sink may not exist yet
fn resolve(path: &Path) -> Option<PathBuf> {
    let absolute = std::path::absolute(path).ok()?;
    let mut existing = absolute.as_path();
    let mut missing = Vec::new();
    loop {
        // a dangling symlink passes lstat and fails canonicalize
        if existing.symlink_metadata().is_ok() {
            let mut resolved = existing.canonicalize().ok()?;
            resolved.extend(missing.iter().rev());
            return Some(resolved);
        }
        // a trailing `..` has no file name and is refused
        missing.push(existing.file_name()?);
        existing = existing.parent()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // expected names computed with caller_directory_name in geolang
    #[test]
    fn caller_directory_name_matches_geolang() {
        let pairs = [
            ("user-42", "user-42-6d894aa3ee802549d7f340e7c1cf0d1c"),
            (
                "auth0|abc/def:ghi",
                "auth0_abc_def_ghi-c5f49df3511e4d63ac2b5e78e3474d9a",
            ),
            (
                "a-very-long-subject-name-that-goes-on-and-on-past-the-sixty-four-character-limit@example.com",
                "a-very-long-subject-name-that-goes-on-and-on-past-the-sixty-four-ef10b24a6794d8d9af78ff82fd80bed5",
            ),
            // one replacement per character, not per byte
            ("é/ü", "___-172f7ec3f2c56f87a09231f4aa5b774b"),
        ];
        for (subject, expected) in pairs {
            assert_eq!(caller_directory_name(subject), expected, "{subject}");
        }
    }
}
