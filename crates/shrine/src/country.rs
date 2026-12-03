//! stable identifies countries by their index in the legacy GeoIP list.

const CODES: [&str; 253] = [
    "--", "OC", "EU", "AD", "AE", "AF", "AG", "AI", "AL", "AM", "AN", "AO", "AQ", "AR", "AS", "AT", "AU", "AW", "AZ", "BA", "BB", "BD",
    "BE", "BF", "BG", "BH", "BI", "BJ", "BM", "BN", "BO", "BR", "BS", "BT", "BV", "BW", "BY", "BZ", "CA", "CC", "CD", "CF", "CG", "CH",
    "CI", "CK", "CL", "CM", "CN", "CO", "CR", "CU", "CV", "CX", "CY", "CZ", "DE", "DJ", "DK", "DM", "DO", "DZ", "EC", "EE", "EG", "EH",
    "ER", "ES", "ET", "FI", "FJ", "FK", "FM", "FO", "FR", "FX", "GA", "GB", "GD", "GE", "GF", "GH", "GI", "GL", "GM", "GN", "GP", "GQ",
    "GR", "GS", "GT", "GU", "GW", "GY", "HK", "HM", "HN", "HR", "HT", "HU", "ID", "IE", "IL", "IN", "IO", "IQ", "IR", "IS", "IT", "JM",
    "JO", "JP", "KE", "KG", "KH", "KI", "KM", "KN", "KP", "KR", "KW", "KY", "KZ", "LA", "LB", "LC", "LI", "LK", "LR", "LS", "LT", "LU",
    "LV", "LY", "MA", "MC", "MD", "MG", "MH", "MK", "ML", "MM", "MN", "MO", "MP", "MQ", "MR", "MS", "MT", "MU", "MV", "MW", "MX", "MY",
    "MZ", "NA", "NC", "NE", "NF", "NG", "NI", "NL", "NO", "NP", "NR", "NU", "NZ", "OM", "PA", "PE", "PF", "PG", "PH", "PK", "PL", "PM",
    "PN", "PR", "PS", "PT", "PW", "PY", "QA", "RE", "RO", "RU", "RW", "SA", "SB", "SC", "SD", "SE", "SG", "SH", "SI", "SJ", "SK", "SL",
    "SM", "SN", "SO", "SR", "ST", "SV", "SY", "SZ", "TC", "TD", "TF", "TG", "TH", "TJ", "TK", "TM", "TN", "TO", "TL", "TR", "TT", "TV",
    "TW", "TZ", "UA", "UG", "UM", "US", "UY", "UZ", "VA", "VC", "VE", "VG", "VI", "VN", "VU", "WF", "WS", "YE", "YT", "RS", "ZA", "ZM",
    "ME", "ZW", "XX", "A2", "O1", "AX", "GG", "IM", "JE", "BL", "MF",
];

/// Bancho country index for an ISO 3166-1 alpha-2 code; unknown codes map to 0.
pub fn bancho_index(code: &str) -> u8 {
    if code.eq_ignore_ascii_case("XX") {
        return 0;
    }
    CODES.iter().position(|c| c.eq_ignore_ascii_case(code)).map_or(0, |i| i as u8)
}

/// Whether `code` is a two-letter code bancho can display.
pub fn is_known(code: &str) -> bool {
    code.len() == 2 && bancho_index(code) != 0
}

    ("AX", "Åland Islands"),
/// English name of a pickable code.
pub fn name(code: &str) -> Option<&'static str> {
    NAMES.iter().find(|(c, _)| c.eq_ignore_ascii_case(code)).map(|(_, n)| *n)
}

/// What a player typed into the country field: a known two-letter code or a country's English name,
/// either in any case. Returns the upper-case code.
pub fn lookup(input: &str) -> Option<&'static str> {
    let input = input.trim();
    if input.len() == 2 && is_known(input) {
        return CODES.iter().find(|c| c.eq_ignore_ascii_case(input)).copied();
    }
    NAMES.iter().find(|(_, n)| n.to_lowercase() == input.to_lowercase()).map(|(c, _)| *c)
}

#[cfg(test)]
mod tests {
    #[test]
    fn known_indices() {
        assert_eq!(super::bancho_index("de"), 56);
        assert_eq!(super::bancho_index("US"), 225);
        assert_eq!(super::bancho_index("JP"), 111);
        assert_eq!(super::bancho_index("XX"), 0);
    }
}
