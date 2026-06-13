//! SMB-CSV → local store migration.
//!
//! Source (verified read-only this session): Zerodha share, per-contract CSVs
//! `NIFTY{DDMMMYY}{STRIKE}{CE|PE}.csv` with header
//! `Ticker,Date,Time,Expiry Date,Open,High,Low,Close,Volume,Open Interest,Padding Flag`.
//! Rules: filter `Padding Flag == 1`; UNION primary + fallback dirs (fallback
//! supplies `06FEB25` missing from primary); skip `GlobalDataFeed *` subdirs.
//! Streaming, one trading day at a time, bounded channel (OOM-safety Layer 2).
//!
//! TODO(Phase 1): filename parser, CSV streaming reader, day grouping, expiry
//! index build, Parquet + `ITDS2` writes, SQLite manifest for idempotency.

/// Parsed components of a per-contract option filename.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractName {
    pub symbol: String,
    /// Expiry token `DDMMMYY` exactly as written in the filename.
    pub expiry_token: String,
    pub strike_x100: i64,
    pub opt_type: crate::types::OptType,
}

/// Parse `NIFTY01AUG2421750CE.csv` → its components. Returns `None` for any name
/// that doesn't match the per-contract option pattern (e.g. subdirectories).
pub fn parse_contract_filename(name: &str) -> Option<ContractName> {
    let stem = name.strip_suffix(".csv")?;
    let (head, opt) = if let Some(h) = stem.strip_suffix("CE") {
        (h, crate::types::OptType::Ce)
    } else if let Some(h) = stem.strip_suffix("PE") {
        (h, crate::types::OptType::Pe)
    } else {
        return None;
    };
    // head = SYMBOL + DDMMMYY + STRIKE. Find the DDMMMYY token: 2 digits, 3
    // alpha (month), 2 digits. Scan for the first such window.
    let bytes = head.as_bytes();
    for i in 0..bytes.len().saturating_sub(6) {
        let is_dd = bytes[i].is_ascii_digit() && bytes[i + 1].is_ascii_digit();
        let is_mmm = bytes[i + 2].is_ascii_alphabetic()
            && bytes[i + 3].is_ascii_alphabetic()
            && bytes[i + 4].is_ascii_alphabetic();
        let is_yy = bytes[i + 5].is_ascii_digit() && bytes[i + 6].is_ascii_digit();
        if is_dd && is_mmm && is_yy {
            let symbol = &head[..i];
            let expiry_token = &head[i..i + 7];
            let strike_str = &head[i + 7..];
            if symbol.is_empty() || strike_str.is_empty() {
                continue;
            }
            let strike: f64 = strike_str.parse().ok()?;
            return Some(ContractName {
                symbol: symbol.to_string(),
                expiry_token: expiry_token.to_string(),
                strike_x100: (strike * 100.0).round() as i64,
                opt_type: opt,
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::OptType;

    #[test]
    fn parses_contract_names() {
        let c = parse_contract_filename("NIFTY01AUG2421750CE.csv").unwrap();
        assert_eq!(c.symbol, "NIFTY");
        assert_eq!(c.expiry_token, "01AUG24");
        assert_eq!(c.strike_x100, 2_175_000);
        assert_eq!(c.opt_type, OptType::Ce);

        let m = parse_contract_filename("MIDCPNIFTY01APR2410000PE.csv").unwrap();
        assert_eq!(m.symbol, "MIDCPNIFTY");
        assert_eq!(m.expiry_token, "01APR24");
        assert_eq!(m.strike_x100, 1_000_000);
        assert_eq!(m.opt_type, OptType::Pe);
    }

    #[test]
    fn rejects_non_contracts() {
        assert!(parse_contract_filename("GlobalDataFeed Date Wise Data").is_none());
        assert!(parse_contract_filename("README.txt").is_none());
        assert!(parse_contract_filename("NIFTY 50.csv").is_none());
    }
}
