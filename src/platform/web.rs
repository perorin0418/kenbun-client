//! HTTPS の接続の設定。証明書を検証できない相手には接続しない。

use std::time::Duration;

use ureq::Agent;
use ureq::tls::{Certificate, RootCerts, TlsConfig, TlsProvider};

/// 信頼する証明書。ふだんは OS が信頼するもの
#[derive(Clone, Default)]
pub enum Trust {
    #[default]
    System,
    /// テストの模擬サーバーの証明書
    Only(Vec<Certificate<'static>>),
}

/// `redirects` は、転送に従う回数の上限。鍵やファイルを送る相手では 0 にする
pub fn agent(trust: &Trust, redirects: u32) -> Agent {
    let provider = if cfg!(windows) { TlsProvider::NativeTls } else { TlsProvider::Rustls };
    let roots = match trust {
        Trust::System if cfg!(windows) => RootCerts::PlatformVerifier,
        Trust::System => RootCerts::WebPki,
        Trust::Only(certs) => RootCerts::new_with_certs(certs),
    };
    let tls = TlsConfig::builder().provider(provider).root_certs(roots).build();
    let minute = Some(Duration::from_secs(60));
    Agent::config_builder()
        .tls_config(tls)
        .https_only(true)
        .http_status_as_error(false)
        .max_redirects(redirects)
        .max_redirects_will_error(false)
        .user_agent("kenbun")
        .timeout_resolve(Some(Duration::from_secs(15)))
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_send_request(minute)
        .timeout_recv_response(minute)
        .timeout_per_read(minute)
        .timeout_per_write(minute)
        .build()
        .into()
}

/// 証明書を検証できなかったか。
pub fn is_bad_certificate(error: &ureq::Error) -> bool {
    match error {
        ureq::Error::Tls(_) => true,
        #[cfg(windows)]
        ureq::Error::NativeTls(_) => true,
        #[cfg(not(windows))]
        ureq::Error::Rustls(e) => is_certificate_error(e),
        // TLS のエラーは、入出力のエラーに包まれて届くこともある
        #[cfg(not(windows))]
        ureq::Error::Io(e) => {
            e.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>()).is_some_and(is_certificate_error)
        }
        _ => false,
    }
}

#[cfg(not(windows))]
fn is_certificate_error(e: &rustls::Error) -> bool {
    matches!(e, rustls::Error::InvalidCertificate(_))
}
