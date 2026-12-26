//! Public pages shared by Dawn's map, browser launcher and spawn validation.

pub const CATALOG: &str = include_str!("sky_pages.tsv");

/// Only a registered initial URL matches. This grants no host-wide access.
pub fn is_dawn_sky_page(url: &str) -> bool {
    url.starts_with("https://")
        && url.bytes().all(|byte| byte.is_ascii_graphic())
        && CATALOG
            .lines()
            .any(|line| line.split_once('\t').is_some_and(|(page, _)| page == url))
}
