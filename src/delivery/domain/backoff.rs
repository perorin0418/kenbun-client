const FIRST_SECONDS: u64 = 10;
const LONGEST_SECONDS: u64 = 600;

/// やり直すまでの待ち時間（秒）。サーバーが指定していれば、それに従う。
/// `failures` は、続けて失敗した回数（1 から）。
pub fn wait_seconds(failures: u32, retry_after_seconds: Option<u64>) -> u64 {
    retry_after_seconds.unwrap_or_else(|| {
        let doublings = failures.saturating_sub(1).min(16);
        (FIRST_SECONDS << doublings).min(LONGEST_SECONDS)
    })
}
