//! HTTPS for the phone: browsers only expose motion sensors (air mouse) to secure pages.
//!
//! A local CA is created once and stored next to state.json. The phone trusts it by
//! installing `/ca.crt`. The CA is name-constrained to private IPv4 ranges, so even if its
//! key leaked it could not impersonate real websites to the phone. The server certificate
//! is issued in memory for the current LAN addresses and re-issued when they change.

use rcgen::{
    BasicConstraints, CertificateParams, CidrSubnet, DistinguishedName, DnType,
    ExtendedKeyUsagePurpose, GeneralSubtree, IsCa, Issuer, KeyPair, KeyUsagePurpose,
    NameConstraints, SanType,
};
use rustls::{
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey,
    ServerConfig,
};
use std::{
    net::{IpAddr, Ipv4Addr},
    path::Path,
    sync::{Arc, Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// (network, mask) the CA may issue for: RFC 1918, CGNAT/Tailscale, loopback.
const PRIVATE: [([u8; 4], [u8; 4]); 5] = [
    ([10, 0, 0, 0], [255, 0, 0, 0]),
    ([172, 16, 0, 0], [255, 240, 0, 0]),
    ([192, 168, 0, 0], [255, 255, 0, 0]),
    ([100, 64, 0, 0], [255, 192, 0, 0]),
    ([127, 0, 0, 0], [255, 0, 0, 0]),
];

pub fn is_private(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    PRIVATE
        .iter()
        .any(|(net, mask)| (0..4).all(|i| o[i] & mask[i] == net[i]))
}

pub struct Tls {
    pub config: Arc<ServerConfig>,
    pub ca_pem: String,
}

static TLS: OnceLock<Tls> = OnceLock::new();

pub fn get() -> Option<&'static Tls> {
    TLS.get()
}

pub fn init(dir: Option<&Path>) {
    match build(dir) {
        Ok(t) => {
            let _ = TLS.set(t);
        }
        Err(e) => eprintln!("[NexiClick] HTTPS disabled: {e}"),
    }
}

/// iOS configuration profile wrapping the CA, so Safari offers to install it directly.
pub fn mobileconfig(ca_pem: &str) -> String {
    let der_b64: String = ca_pem.lines().filter(|l| !l.starts_with("-----")).collect();
    // Derived from the CA (FNV-1a), so reinstalling replaces the profile instead of adding a
    // second one, while two PCs' profiles stay separate.
    let h = ca_pem.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    let uuid = |n: u64| {
        let x = (h ^ n).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let y = x.rotate_left(29) ^ h;
        format!(
            "{:08X}-{:04X}-{:04X}-{:04X}-{:012X}",
            x >> 32,
            (x >> 16) & 0xffff,
            x & 0xffff,
            y >> 48,
            y & 0xffff_ffff_ffff
        )
    };
    let (cert_uuid, profile_uuid) = (uuid(1), uuid(2));
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>PayloadContent</key>
  <array>
    <dict>
      <key>PayloadCertificateFileName</key><string>Nexi-Click-CA.cer</string>
      <key>PayloadContent</key><data>{der_b64}</data>
      <key>PayloadDescription</key><string>Nexi Click local CA</string>
      <key>PayloadDisplayName</key><string>Nexi Click local CA</string>
      <key>PayloadIdentifier</key><string>app.nexiclick.ca.{h:016x}.cert</string>
      <key>PayloadType</key><string>com.apple.security.root</string>
      <key>PayloadUUID</key><string>{cert_uuid}</string>
      <key>PayloadVersion</key><integer>1</integer>
    </dict>
  </array>
  <key>PayloadDescription</key><string>Lets this device open Nexi Click on your PC over HTTPS without warnings. The certificate was created on your PC and can only vouch for private network addresses.</string>
  <key>PayloadDisplayName</key><string>Nexi Click</string>
  <key>PayloadIdentifier</key><string>app.nexiclick.ca.{h:016x}</string>
  <key>PayloadOrganization</key><string>Nexi Click</string>
  <key>PayloadRemovalDisallowed</key><false/>
  <key>PayloadType</key><string>Configuration</string>
  <key>PayloadUUID</key><string>{profile_uuid}</string>
  <key>PayloadVersion</key><integer>1</integer>
</dict>
</plist>
"#
    )
}

fn ca_params() -> CertificateParams {
    let mut p = CertificateParams::default();
    p.distinguished_name = DistinguishedName::new();
    p.distinguished_name
        .push(DnType::CommonName, "Nexi Click local CA");
    p.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    p.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    let mut permitted: Vec<GeneralSubtree> = PRIVATE
        .iter()
        .map(|&(n, m)| GeneralSubtree::IpAddress(CidrSubnet::V4(n, m)))
        .collect();
    // Permitting one dummy DNS domain forbids every real hostname.
    permitted.push(GeneralSubtree::DnsName("nexiclick.invalid".into()));
    p.name_constraints = Some(NameConstraints {
        permitted_subtrees: permitted,
        excluded_subtrees: vec![],
    });
    p
}

/// Loads the persisted CA or creates it. Returns (issuer, CA cert PEM).
fn load_ca(dir: Option<&Path>) -> Res<(Issuer<'static, KeyPair>, String)> {
    let (key_path, crt_path) = match dir {
        Some(d) => (Some(d.join("ca-key.pem")), Some(d.join("ca.crt"))),
        None => (None, None),
    };
    if let (Some(k), Some(c)) = (&key_path, &crt_path) {
        if let (Ok(k), Ok(c)) = (std::fs::read_to_string(k), std::fs::read_to_string(c)) {
            return Ok((Issuer::new(ca_params(), KeyPair::from_pem(&k)?), c));
        }
    }
    let key = KeyPair::generate()?;
    let mut params = ca_params();
    let y = this_year();
    params.not_before = rcgen::date_time_ymd(y - 1, 1, 1);
    params.not_after = rcgen::date_time_ymd(y + 20, 1, 1);
    let pem = params.self_signed(&key)?.pem();
    if let (Some(d), Some(k), Some(c)) = (dir, key_path, crt_path) {
        std::fs::create_dir_all(d)?;
        write_private(&k, &key.serialize_pem())?;
        std::fs::write(c, &pem)?;
    }
    Ok((Issuer::new(ca_params(), key), pem))
}

fn write_private(path: &Path, data: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)?.write_all(data.as_bytes())
}

/// Current UTC year (±1 day at New Year), good enough for certificate validity windows.
fn this_year() -> i32 {
    let days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400);
    1970 + (days as f64 / 365.2425) as i32
}

fn leaf_ips() -> Vec<IpAddr> {
    let mut ips: Vec<IpAddr> = crate::lan::list()
        .into_iter()
        .filter_map(|a| a.address.parse::<Ipv4Addr>().ok())
        .filter(|ip| is_private(*ip))
        .map(IpAddr::V4)
        .collect();
    ips.push(IpAddr::V4(Ipv4Addr::LOCALHOST));
    ips.sort();
    ips.dedup();
    ips
}

/// Issues a server certificate. Returns (cert PEM, key PEM).
fn issue(ca: &Issuer<'static, KeyPair>, ips: &[IpAddr]) -> Res<(String, String)> {
    let key = KeyPair::generate()?;
    let mut p = CertificateParams::default();
    p.distinguished_name = DistinguishedName::new();
    p.distinguished_name
        .push(DnType::CommonName, "nexiclick.invalid");
    p.subject_alt_names = ips.iter().map(|&ip| SanType::IpAddress(ip)).collect();
    p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    // iOS rejects TLS certificates valid for more than 825 days.
    let y = this_year();
    p.not_before = rcgen::date_time_ymd(y, 1, 1);
    p.not_after = rcgen::date_time_ymd(y + 1, 12, 31);
    Ok((p.signed_by(&key, ca)?.pem(), key.serialize_pem()))
}

fn certified(
    cert_pem: &str,
    key_pem: &str,
    ca_der: &CertificateDer<'static>,
) -> Res<Arc<CertifiedKey>> {
    let key = KeyPair::from_pem(key_pem)?;
    let der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
    let signer = rustls::crypto::ring::sign::any_supported_type(&der)?;
    Ok(Arc::new(CertifiedKey::new(
        vec![pem_to_der(cert_pem)?, ca_der.clone()],
        signer,
    )))
}

/// The server certificate is kept on disk and reused across restarts: Safari's
/// "visit this website anyway" exception is pinned to one exact certificate.
struct Leaf {
    ips: Vec<IpAddr>,
    key: Arc<CertifiedKey>,
}

struct Resolver {
    ca: Issuer<'static, KeyPair>,
    ca_der: CertificateDer<'static>,
    dir: Option<std::path::PathBuf>,
    current: Mutex<Leaf>,
}

fn load_leaf(dir: Option<&Path>, ca_der: &CertificateDer<'static>) -> Option<Leaf> {
    let d = dir?;
    let ips = std::fs::read_to_string(d.join("server-ips.txt")).ok()?;
    let ips = ips
        .split_whitespace()
        .filter_map(|s| s.parse().ok())
        .collect();
    let cert = std::fs::read_to_string(d.join("server.crt")).ok()?;
    let key = std::fs::read_to_string(d.join("server-key.pem")).ok()?;
    Some(Leaf {
        ips,
        key: certified(&cert, &key, ca_der).ok()?,
    })
}

fn reissue(
    ca: &Issuer<'static, KeyPair>,
    ca_der: &CertificateDer<'static>,
    dir: Option<&Path>,
) -> Res<Leaf> {
    let ips = leaf_ips();
    let (cert, key) = issue(ca, &ips)?;
    if let Some(d) = dir {
        write_private(&d.join("server-key.pem"), &key)?;
        std::fs::write(d.join("server.crt"), &cert)?;
        let list: Vec<String> = ips.iter().map(IpAddr::to_string).collect();
        std::fs::write(d.join("server-ips.txt"), list.join("\n"))?;
    }
    eprintln!("[NexiClick] Issued a new HTTPS certificate.");
    Ok(Leaf {
        key: certified(&cert, &key, ca_der)?,
        ips,
    })
}

/// Only the address in the QR code matters; ignoring the rest (Docker bridges come and go)
/// keeps the certificate stable.
fn primary_ip() -> Option<IpAddr> {
    crate::lan::resolve(None).address.parse().ok()
}

fn covers(leaf: &Leaf, ip: Option<IpAddr>) -> bool {
    ip.is_none_or(|ip| leaf.ips.contains(&ip) || !matches!(ip, IpAddr::V4(v4) if is_private(v4)))
}

impl std::fmt::Debug for Resolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Resolver")
    }
}

impl ResolvesServerCert for Resolver {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let mut cur = self.current.lock().unwrap_or_else(|e| e.into_inner());
        if !covers(&cur, primary_ip()) {
            match reissue(&self.ca, &self.ca_der, self.dir.as_deref()) {
                Ok(l) => *cur = l,
                Err(e) => eprintln!("[NexiClick] Certificate re-issue failed: {e}"),
            }
        }
        Some(cur.key.clone())
    }
}

fn build(dir: Option<&Path>) -> Res<Tls> {
    let (ca, ca_pem) = load_ca(dir)?;
    let ca_der = pem_to_der(&ca_pem)?;
    let leaf = match load_leaf(dir, &ca_der).filter(|l| covers(l, primary_ip())) {
        Some(l) => l,
        None => reissue(&ca, &ca_der, dir)?,
    };
    let resolver = Resolver {
        ca,
        ca_der,
        dir: dir.map(Path::to_path_buf),
        current: Mutex::new(leaf),
    };
    let config =
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(resolver));
    Ok(Tls {
        config: Arc::new(config),
        ca_pem,
    })
}

fn pem_to_der(pem: &str) -> Res<CertificateDer<'static>> {
    use rustls::pki_types::pem::PemObject;
    Ok(CertificateDer::from_pem_slice(pem.as_bytes())?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobileconfig_embeds_ca_and_is_stable() {
        let pem = "-----BEGIN CERTIFICATE-----\nAAAA\nBBBB\n-----END CERTIFICATE-----\n";
        let p = mobileconfig(pem);
        assert!(p.contains("<data>AAAABBBB</data>") && !p.contains("-----"));
        assert_eq!(p, mobileconfig(pem), "same CA must give the same identifiers");
        assert_ne!(p, mobileconfig(&pem.replace("BBBB", "CCCC")));
    }

    #[test]
    fn private_ranges() {
        assert!(is_private(Ipv4Addr::new(192, 168, 0, 117)));
        assert!(is_private(Ipv4Addr::new(172, 31, 255, 1)));
        assert!(is_private(Ipv4Addr::new(100, 92, 88, 125)));
        assert!(!is_private(Ipv4Addr::new(172, 32, 0, 1)));
        assert!(!is_private(Ipv4Addr::new(134, 28, 146, 116)));
    }

    #[test]
    fn issues_chain() {
        let t = build(None).unwrap();
        assert!(t.ca_pem.starts_with("-----BEGIN CERTIFICATE-----"));
    }
}
