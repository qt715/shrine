//! Local certificate authority for running stable against a private domain
//! without a public certificate (stable requires HTTPS on every subdomain).

use std::path::Path;

use anyhow::{Context, Result, bail};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, GeneralSubtree, IsCa, Issuer, KeyPair, KeyUsagePurpose,
    NameConstraints,
};

/// Creates (or reuses) `ca.crt`/`ca.key` in `dir` and issues `server.crt`/
/// `server.key` for `domain` and `*.domain`.
///
/// The CA is name-constrained to `domain`: users import it as a trusted root,
/// and a leaked `ca.key` must not be able to impersonate any other site.
pub fn generate(dir: &Path, domain: &str) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let (ca_crt, ca_key, ca_domain) = (dir.join("ca.crt"), dir.join("ca.key"), dir.join("ca.domain"));

    let issuer = if ca_crt.exists() && ca_key.exists() {
        // A CA constrained to another domain (or an older unconstrained one) can't sign for this one.
        let constrained_to = std::fs::read_to_string(&ca_domain).unwrap_or_default();
        if constrained_to.trim() != domain {
            bail!(
                "{} is not constrained to {domain}; delete ca.crt/ca.key/ca.domain in {} and re-run (then trust the new ca.crt)",
                ca_crt.display(),
                dir.display()
            );
        }
        let key = KeyPair::from_pem(&std::fs::read_to_string(&ca_key)?)?;
        println!("reusing existing CA {}", ca_crt.display());
        Issuer::from_ca_cert_pem(&std::fs::read_to_string(&ca_crt)?, key)?
    } else {
        let mut params = CertificateParams::new(Vec::<String>::new())?;
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        params.distinguished_name.push(DnType::CommonName, format!("Shrine local CA ({domain})"));
        params.distinguished_name.push(DnType::OrganizationName, "Shrine");
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign, KeyUsagePurpose::DigitalSignature];
        params.name_constraints =
            Some(NameConstraints { permitted_subtrees: vec![GeneralSubtree::DnsName(domain.to_owned())], excluded_subtrees: vec![] });
        params.not_before = rcgen::date_time_ymd(2024, 1, 1);
        params.not_after = rcgen::date_time_ymd(2044, 1, 1);
        let key = KeyPair::generate()?;
        let cert = params.self_signed(&key)?;
        write_private(&ca_key, &key.serialize_pem())?;
        std::fs::write(&ca_crt, cert.pem())?;
        std::fs::write(&ca_domain, domain)?;
        println!("created CA {} (only valid for {domain})", ca_crt.display());
        Issuer::new(params, key)
    };

    let mut params = CertificateParams::new(vec![domain.to_owned(), format!("*.{domain}")])?;
    params.distinguished_name.push(DnType::CommonName, domain);
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature, KeyUsagePurpose::KeyEncipherment];
    // Strict X.509 verifiers (e.g. Python 3.13, recent OpenSSL profiles) require it.
    params.use_authority_key_identifier_extension = true;
    params.not_before = rcgen::date_time_ymd(2024, 1, 1);
    // Clients reject leaf certificates valid for more than ~825 days.
    params.not_after = time::OffsetDateTime::now_utc() + time::Duration::days(800);
    let key = KeyPair::generate()?;
    let cert = params.signed_by(&key, &issuer)?;
    write_private(&dir.join("server.key"), &key.serialize_pem())?;
    std::fs::write(dir.join("server.crt"), cert.pem())?;
    println!("issued {} for {domain} and *.{domain}", dir.join("server.crt").display());
    Ok(())
}

fn write_private(path: &Path, contents: &str) -> Result<()> {
    std::fs::write(path, contents)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Renders a `.reg` file that adds the PEM certificate `ca_pem` to the current
/// user's trusted roots. Wine has no `certutil`, but its crypt32 reads this key,
/// so `wine regedit ca.reg` trusts the CA inside one prefix without touching the
/// host's system store.
pub fn root_store_reg(ca_pem: &str) -> Result<Vec<u8>> {
    use base64::Engine;
    use sha1::Digest;

    let body: String = ca_pem.lines().filter(|l| !l.starts_with("-----")).collect();
    let der = base64::engine::general_purpose::STANDARD.decode(body.trim()).context("ca.crt is not a PEM certificate")?;
    let thumbprint = hex::encode_upper(sha1::Sha1::digest(&der));
    // A serialized CERT_CONTEXT property: CERT_CERT_PROP_ID (32), reserved 1, length, DER.
    let mut blob = Vec::with_capacity(der.len() + 12);
    blob.extend_from_slice(&32u32.to_le_bytes());
    blob.extend_from_slice(&1u32.to_le_bytes());
    blob.extend_from_slice(&u32::try_from(der.len())?.to_le_bytes());
    blob.extend_from_slice(&der);
    let hex: Vec<String> = blob.iter().map(|b| format!("{b:02x}")).collect();
    let text = format!(
        "Windows Registry Editor Version 5.00\r\n\r\n[HKEY_CURRENT_USER\\Software\\Microsoft\\SystemCertificates\\Root\\Certificates\\{thumbprint}]\r\n\"Blob\"=hex:{}\r\n",
        hex.join(",")
    );
    // regedit expects UTF-16LE with a byte order mark.
    let mut out = vec![0xFF, 0xFE];
    out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    Ok(out)
}
