// runtime / state / app の複数箇所で必要になった小さな helper を集める。
// - atomic_write: single writer 前提で書き途中クラッシュを防ぐ書き込み
// - now_* 系: 時刻取得は time crate に統一する

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

// 同一 file system 内なら rename は atomic なので、tmp に書いてから rename する。
// クラッシュしても対象 path は「旧内容のまま」または「新内容」のどちらか。
pub fn atomic_write(path: &Path, content: &[u8]) -> Result<()> {
    let file_name = path.file_name().context("path has no file name")?;
    let temporary = path.with_file_name(format!(".{}.tmp", file_name.to_string_lossy()));
    fs::write(&temporary, content)?;
    fs::rename(temporary, path)?;
    Ok(())
}

// UTC 秒精度 (小数部なし) の ISO8601 タイムスタンプ。frontmatter に載せる用。
pub fn now_iso8601_utc() -> String {
    let format =
        time::macros::format_description!("[year]-[month]-[day]T[hour]:[minute]:[second]Z");
    time::OffsetDateTime::now_utc()
        .format(&format)
        .unwrap_or_default()
}

// Unix epoch 秒。state.json の started_at 等、機械的な比較に使う。
pub fn now_unix_secs() -> u64 {
    time::OffsetDateTime::now_utc().unix_timestamp().max(0) as u64
}

// Unix epoch ナノ秒。session id 発番の entropy として使う。
pub fn now_unix_nanos() -> i128 {
    time::OffsetDateTime::now_utc().unix_timestamp_nanos()
}
