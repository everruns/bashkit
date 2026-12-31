//! The native half of `@everruns/bashkit-git`.

use bashkit_add_on::node::{CommandExternal, external};
use bashkit_git::Git;
use napi_derive::napi;

#[napi(object)]
pub struct Author {
    pub name: String,
    pub email: String,
}

/// `index.js` has checked the numbers.
#[napi(ts_return_type = "unknown")]
pub fn create_command(
    author: Option<Author>,
    max_object_bytes: Option<f64>,
    cache_bytes: Option<f64>,
) -> CommandExternal {
    let mut git = Git::new();
    if let Some(Author { name, email }) = author {
        git = git.author(name, email);
    }
    if let Some(bytes) = max_object_bytes {
        git = git.max_object_bytes(bytes as u64);
    }
    if let Some(bytes) = cache_bytes {
        git = git.cache_bytes(bytes as usize);
    }
    external("git", env!("CARGO_PKG_VERSION"), git)
}
