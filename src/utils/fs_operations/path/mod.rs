//! Internal native lexical path implementation, imported from sugar_path 3.0.0.
//! Maps to CC utils/fsOperations.ts's node:path dependency; see ORIGIN.md.
//! Windows lexical corrections and remaining compatibility seams: ORIGIN.md.

mod borrowed;
mod cwd;
mod lexical;
mod normalize;
mod owned;
mod relative;
mod relative_string;
mod slash;
#[cfg(target_family = "windows")]
mod windows;
#[cfg(any(windows, test))]
pub(crate) mod windows_cwd;
#[cfg(any(windows, test))]
pub(crate) mod windows_lexical;
#[cfg(any(windows, test))]
pub(crate) mod windows_normalize;
#[cfg(any(windows, test))]
pub(crate) mod windows_relative;
#[cfg(any(target_family = "windows", test))]
pub(crate) mod windows_syntax;

pub(crate) use borrowed::SugarPath;
// The owned-path API is exercised only by the ported library tests.
#[cfg(test)]
pub(crate) use owned::SugarPathBuf;

#[cfg(test)]
mod tests;
