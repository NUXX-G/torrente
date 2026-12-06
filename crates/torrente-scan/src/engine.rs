//! Engines and how their opinions combine.

use std::path::Path;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::{Finding, Hashes, Verdict};

/// An antimalware engine. Local engines read the file; online engines only ever see
/// `hashes`.
#[async_trait]
pub trait ScanEngine: Send + Sync {
    /// Stable identifier (`clamav`, `virustotal`, …).
    fn id(&self) -> &'static str;
    /// Local engines run first and need no network.
    fn local(&self) -> bool;
    async fn scan(&self, path: &Path, hashes: &Hashes) -> Verdict;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineResult {
    pub engine: String,
    pub verdict: Verdict,
}

/// One verdict for the file:
/// - any MALICIOUS → MALICIOUS; any SUSPICIOUS (engine or file-type finding) → SUSPICIOUS;
/// - otherwise CLEAN if at least one engine analysed it and found nothing;
/// - otherwise ERROR if every engine failed, UNKNOWN if nobody had data (or no engines).
pub fn combine(findings: &[Finding], engines: &[EngineResult]) -> Verdict {
    if let Some(m) = engines
        .iter()
        .find(|e| matches!(e.verdict, Verdict::Malicious(_)))
    {
        return Verdict::Malicious(format!(
            "{}: {}",
            m.engine,
            m.verdict.detail().unwrap_or("")
        ));
    }
    if let Some(s) = engines
        .iter()
        .find(|e| matches!(e.verdict, Verdict::Suspicious(_)))
    {
        return Verdict::Suspicious(format!(
            "{}: {}",
            s.engine,
            s.verdict.detail().unwrap_or("")
        ));
    }
    if let Some(f) = findings.first() {
        return Verdict::Suspicious(describe(f));
    }
    if engines.iter().any(|e| e.verdict == Verdict::Clean) {
        return Verdict::Clean;
    }
    if !engines.is_empty()
        && engines
            .iter()
            .all(|e| matches!(e.verdict, Verdict::Error(_)))
    {
        let msg: Vec<String> = engines
            .iter()
            .map(|e| format!("{}: {}", e.engine, e.verdict.detail().unwrap_or("")))
            .collect();
        return Verdict::Error(msg.join("; "));
    }
    Verdict::Unknown
}

/// Short English description of a finding (the interface translates the kind).
pub fn describe(f: &Finding) -> String {
    match f {
        Finding::DangerousExtension(e) => format!("dangerous file type .{e}"),
        Finding::DoubleExtension(e) => format!("misleading double extension .{e}"),
        Finding::ExecutableContent(k) => format!("content is a {k}"),
        Finding::TypeMismatch { claimed, actual } => {
            format!("named .{claimed} but the content is .{actual}")
        }
        Finding::EncryptedArchive => "password-protected archive".into(),
        Finding::UnexpectedInMedia => "executable or protected archive in a media torrent".into(),
        Finding::ExecutableScript => "executable script".into(),
    }
}

/// Runs every engine on a file: local engines first, then online ones, in order.
pub async fn run_engines(
    engines: &[std::sync::Arc<dyn ScanEngine>],
    path: &Path,
    hashes: &Hashes,
) -> Vec<EngineResult> {
    let mut out = Vec::new();
    for local in [true, false] {
        for e in engines.iter().filter(|e| e.local() == local) {
            out.push(EngineResult {
                engine: e.id().into(),
                verdict: e.scan(path, hashes).await,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(e: &str, v: Verdict) -> EngineResult {
        EngineResult {
            engine: e.into(),
            verdict: v,
        }
    }

    #[test]
    fn combining() {
        assert_eq!(combine(&[], &[]), Verdict::Unknown);
        assert_eq!(combine(&[], &[r("a", Verdict::Unknown)]), Verdict::Unknown);
        assert_eq!(
            combine(
                &[],
                &[r("a", Verdict::Clean), r("b", Verdict::Error("x".into()))]
            ),
            Verdict::Clean
        );
        assert!(matches!(
            combine(&[], &[r("a", Verdict::Error("tor".into()))]),
            Verdict::Error(_)
        ));
        assert!(matches!(
            combine(
                &[],
                &[r("a", Verdict::Clean), r("b", Verdict::Malicious("Trojan".into()))]
            ),
            Verdict::Malicious(m) if m.contains("Trojan")
        ));
        // A file-type finding is enough to keep a "clean" file in quarantine.
        assert!(matches!(
            combine(
                &[Finding::DangerousExtension("exe".into())],
                &[r("a", Verdict::Clean)]
            ),
            Verdict::Suspicious(_)
        ));
        assert!(Verdict::Clean.releasable(true));
        assert!(Verdict::Unknown.releasable(false));
        assert!(!Verdict::Unknown.releasable(true));
        assert!(!Verdict::Error("x".into()).releasable(false));
    }
}
