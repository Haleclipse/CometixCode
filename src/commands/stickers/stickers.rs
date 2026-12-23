//! Maps to: CC `commands/stickers/stickers.ts`.

/// Maps to: CC `call()` (`stickers.ts:4-16`).
pub async fn call() -> anyhow::Result<String> {
    let url = "https://www.stickermule.com/claudecode";
    // CC `openBrowser` answers false rather than throwing.
    let success = matches!(crate::utils::browser::open_browser(url).await, Ok(true));

    Ok(if success {
        "Opening sticker page in browser…".to_string()
    } else {
        format!("Failed to open browser. Visit: {url}")
    })
}
