//! Authenticode verification via `WinVerifyTrust`.
//!
//! Most Windows binaries carry no embedded signature and are instead covered by a
//! security catalog, so an embedded-only check would flag `svchost.exe` as unsigned.
//! We therefore try the embedded signature first, then look the file hash up in the
//! catalog database (SHA-256, falling back to SHA-1).
//!
//! Verification never touches the network (`WTD_CACHE_ONLY_URL_RETRIEVAL`, no
//! revocation checks) and never shows UI.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use core_types::{SignatureInfo, SignatureStatus};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE, HWND};
use windows::Win32::Security::Cryptography::Catalog::{
    CATALOG_INFO, CryptCATAdminAcquireContext2, CryptCATAdminCalcHashFromFileHandle2,
    CryptCATAdminEnumCatalogFromHash, CryptCATAdminReleaseCatalogContext,
    CryptCATAdminReleaseContext, CryptCATCatalogInfoFromContext,
};
use windows::Win32::Security::Cryptography::{
    BCRYPT_SHA256_ALGORITHM, CERT_CONTEXT, CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW,
};
use windows::Win32::Security::WinTrust::{
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_CATALOG_INFO, WINTRUST_DATA, WINTRUST_FILE_INFO,
    WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_CATALOG, WTD_CHOICE_FILE,
    WTD_REVOCATION_CHECK_NONE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY,
    WTD_UI_NONE, WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
use windows::core::PCWSTR;

/// Root certificates that identify first-party Microsoft signing. Matched by exact name and
/// only trusted when the whole chain verified, so a lookalike root can't be in the chain.
/// Deliberately excludes "Microsoft Identity Verification Root Certificate Authority 2020",
/// the root behind Azure Trusted Signing, which third parties can obtain.
const MICROSOFT_ROOTS: &[&str] = &[
    "Microsoft Root Authority",
    "Microsoft Root Certificate Authority",
    "Microsoft Root Certificate Authority 2010",
    "Microsoft Root Certificate Authority 2011",
    "Microsoft ECC Product Root Certificate Authority 2018",
    "Microsoft ECC Root Certificate Authority 2017",
    "Microsoft RSA Root Certificate Authority 2017",
];

/// Who signed the file, taken from the verified signer chain.
struct Signer {
    publisher: Option<String>,
    root_name: Option<String>,
}

/// What a `WinVerifyTrust` result code means for us.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Valid,
    /// No embedded signature (the file may still be catalog-signed).
    NoSignature,
    /// A signature exists but is untrusted, tampered with, expired, or similar.
    Invalid,
    /// Environmental failure (file error, sharing violation, ...): says nothing about the file.
    Unknown,
}

fn classify(code: i32) -> Outcome {
    const TRUST_E_SUBJECT_NOT_TRUSTED: u32 = 0x800B_0004;
    const TRUST_E_CERT_SIGNATURE: u32 = 0x8009_6004;
    const TRUST_E_TIME_STAMP: u32 = 0x8009_6005;
    const TRUST_E_BAD_DIGEST: u32 = 0x8009_6010;

    if code == 0 {
        return Outcome::Valid;
    }
    let unsigned = code as u32;
    match unsigned {
        0x800B_0100 | 0x800B_0001 | 0x800B_0003 => Outcome::NoSignature,
        // CERT_E_* (expired, untrusted root, revoked, chaining, ...) incl. TRUST_E_EXPLICIT_DISTRUST.
        0x800B_0101..=0x800B_01FF
        | TRUST_E_SUBJECT_NOT_TRUSTED
        | TRUST_E_CERT_SIGNATURE
        | TRUST_E_TIME_STAMP
        | TRUST_E_BAD_DIGEST => Outcome::Invalid,
        _ => Outcome::Unknown,
    }
}

/// Verify the signature of the file at `path`. Never panics; failures map to
/// [`SignatureStatus::Unknown`].
pub fn verify(path: &Path) -> SignatureInfo {
    let Some(file) = FileHandle::open(path) else {
        return SignatureInfo::with_status(SignatureStatus::Unknown);
    };
    let wide_path = to_wide(path);

    let (code, signer) = verify_embedded(&wide_path, &file);
    match classify(code) {
        Outcome::Valid => signed_info(signer, false),
        Outcome::Invalid => invalid_info(signer, false),
        Outcome::Unknown => SignatureInfo::with_status(SignatureStatus::Unknown),
        Outcome::NoSignature => match verify_catalog(&wide_path, &file) {
            // Couldn't hash the file or reach the catalog store: not the same as "unsigned".
            CatalogLookup::Failed => SignatureInfo::with_status(SignatureStatus::Unknown),
            CatalogLookup::Found(catalog_code, signer) => match classify(catalog_code) {
                Outcome::Valid => signed_info(signer, true),
                Outcome::Unknown => SignatureInfo::with_status(SignatureStatus::Unknown),
                Outcome::Invalid | Outcome::NoSignature => invalid_info(signer, true),
            },
            CatalogLookup::NotFound if is_packaged_path(path) => SignatureInfo::with_status(SignatureStatus::Packaged),
            CatalogLookup::NotFound => SignatureInfo::with_status(SignatureStatus::Unsigned),
        },
    }
}

fn signed_info(signer: Option<Signer>, catalog_signed: bool) -> SignatureInfo {
    let (publisher, microsoft_rooted) = signer.map_or((None, false), |s| {
        let rooted = s.root_name.as_deref().is_some_and(|r| MICROSOFT_ROOTS.contains(&r));
        (s.publisher, rooted)
    });
    SignatureInfo { status: SignatureStatus::Signed, publisher, catalog_signed, microsoft_rooted }
}

fn invalid_info(signer: Option<Signer>, catalog_signed: bool) -> SignatureInfo {
    SignatureInfo {
        status: SignatureStatus::Invalid,
        publisher: signer.and_then(|s| s.publisher),
        catalog_signed,
        microsoft_rooted: false,
    }
}

fn is_packaged_path(path: &Path) -> bool {
    path.to_string_lossy().to_lowercase().contains("\\windowsapps\\")
}

fn to_wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

/// Owned file handle opened with sharing flags permissive enough for running executables.
struct FileHandle(HANDLE);

impl FileHandle {
    fn open(path: &Path) -> Option<Self> {
        let wide = to_wide(path);
        // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call.
        let handle = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        };
        handle.ok().map(Self)
    }
}

impl Drop for FileHandle {
    fn drop(&mut self) {
        // SAFETY: the handle was returned by CreateFileW and is closed exactly once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Owned catalog-admin context.
struct CatAdmin(isize);

impl CatAdmin {
    fn acquire(algorithm: PCWSTR) -> Option<Self> {
        let mut handle = 0isize;
        // SAFETY: `handle` is a valid out-pointer; `algorithm` is null (SHA-1) or a static string.
        unsafe { CryptCATAdminAcquireContext2(&mut handle, None, algorithm, None, None) }
            .ok()
            .map(|()| Self(handle))
    }
}

impl Drop for CatAdmin {
    fn drop(&mut self) {
        // SAFETY: context came from CryptCATAdminAcquireContext2 and is released once.
        unsafe {
            let _ = CryptCATAdminReleaseContext(self.0, 0);
        }
    }
}

fn base_data() -> WINTRUST_DATA {
    WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE,
        ..Default::default()
    }
}

/// Runs the verify/read-signer/close cycle on a prepared `WINTRUST_DATA`.
///
/// # Safety
/// `data.Anonymous` must point at a live, correctly initialised file or catalog info struct.
unsafe fn run_trust(data: &mut WINTRUST_DATA) -> (i32, Option<Signer>) {
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // INVALID_HANDLE_VALUE as the window means "no UI".
    let hwnd = HWND(-1isize as *mut c_void);

    // SAFETY: caller guarantees `data` is valid; `action` is a local GUID.
    let code = unsafe { WinVerifyTrust(hwnd, &mut action, std::ptr::from_mut(data).cast()) };
    // SAFETY: state data is valid until the CLOSE call below.
    let signer = unsafe { read_signer(data) };

    data.dwStateAction = WTD_STATEACTION_CLOSE;
    // SAFETY: same `data`, now asking the provider to release its state.
    unsafe { WinVerifyTrust(hwnd, &mut action, std::ptr::from_mut(data).cast()) };
    (code, signer)
}

fn verify_embedded(wide_path: &[u16], file: &FileHandle) -> (i32, Option<Signer>) {
    let mut file_info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide_path.as_ptr()),
        // Reuse the open handle so the file isn't reopened (and can't change in between).
        hFile: file.0,
        ..Default::default()
    };
    let mut data = base_data();
    data.dwUnionChoice = WTD_CHOICE_FILE;
    data.Anonymous.pFile = &mut file_info;
    // SAFETY: `file_info` and `wide_path` outlive the call.
    unsafe { run_trust(&mut data) }
}

/// Result of looking a file's hash up in the catalog store.
enum CatalogLookup {
    Found(i32, Option<Signer>),
    /// The hash was computed but is in no catalog.
    NotFound,
    /// The hash couldn't be computed (I/O or API failure), so nothing is known.
    Failed,
}

fn verify_catalog(wide_path: &[u16], file: &FileHandle) -> CatalogLookup {
    // SHA-256 catalogs first, then legacy SHA-1 (null algorithm).
    let mut completed = false;
    for algorithm in [BCRYPT_SHA256_ALGORITHM, PCWSTR::null()] {
        match verify_catalog_with(algorithm, wide_path, file) {
            CatalogLookup::Found(code, signer) => return CatalogLookup::Found(code, signer),
            CatalogLookup::NotFound => completed = true,
            CatalogLookup::Failed => {}
        }
    }
    if completed { CatalogLookup::NotFound } else { CatalogLookup::Failed }
}

fn verify_catalog_with(algorithm: PCWSTR, wide_path: &[u16], file: &FileHandle) -> CatalogLookup {
    let Some(admin) = CatAdmin::acquire(algorithm) else {
        return CatalogLookup::Failed;
    };

    let mut hash_len = 0u32;
    // SAFETY: first call with no buffer only queries the required size.
    if unsafe { CryptCATAdminCalcHashFromFileHandle2(admin.0, file.0, &mut hash_len, None, None) }.is_err() {
        return CatalogLookup::Failed;
    }
    let mut hash = vec![0u8; hash_len as usize];
    // SAFETY: `hash` has `hash_len` bytes.
    if unsafe { CryptCATAdminCalcHashFromFileHandle2(admin.0, file.0, &mut hash_len, Some(hash.as_mut_ptr()), None) }
        .is_err()
    {
        return CatalogLookup::Failed;
    }
    hash.truncate(hash_len as usize);

    // SAFETY: valid admin context and hash slice; no previous catalog.
    let catalog = unsafe { CryptCATAdminEnumCatalogFromHash(admin.0, &hash, None, None) };
    if catalog == 0 {
        return CatalogLookup::NotFound;
    }

    let mut info = CATALOG_INFO { cbStruct: size_of::<CATALOG_INFO>() as u32, ..Default::default() };
    // SAFETY: `catalog` is a live catalog context for `admin`; `info` is correctly sized.
    let have_info = unsafe { CryptCATCatalogInfoFromContext(catalog, &mut info, 0) }.is_ok();

    let result = have_info.then(|| {
        let member_tag: Vec<u16> =
            hash.iter().map(|b| format!("{b:02X}")).collect::<String>().encode_utf16().chain([0]).collect();
        let mut catalog_info = WINTRUST_CATALOG_INFO {
            cbStruct: size_of::<WINTRUST_CATALOG_INFO>() as u32,
            pcwszCatalogFilePath: PCWSTR(info.wszCatalogFile.as_ptr()),
            pcwszMemberTag: PCWSTR(member_tag.as_ptr()),
            pcwszMemberFilePath: PCWSTR(wide_path.as_ptr()),
            hMemberFile: file.0,
            pbCalculatedFileHash: hash.as_mut_ptr(),
            cbCalculatedFileHash: hash_len,
            hCatAdmin: admin.0,
            ..Default::default()
        };
        let mut data = base_data();
        data.dwUnionChoice = WTD_CHOICE_CATALOG;
        data.Anonymous.pCatalog = &mut catalog_info;
        // SAFETY: every pointer in `catalog_info` refers to a local that outlives this call.
        unsafe { run_trust(&mut data) }
    });

    // SAFETY: `catalog` belongs to `admin` and is released exactly once, before `admin` drops.
    unsafe {
        let _ = CryptCATAdminReleaseCatalogContext(admin.0, catalog, 0);
    }
    match result {
        Some((code, signer)) => CatalogLookup::Found(code, signer),
        None => CatalogLookup::NotFound,
    }
}

/// Reads the leaf publisher and root issuer from the provider's first signer chain.
///
/// # Safety
/// `data.hWVTStateData` must be state returned by a `WinVerifyTrust` VERIFY call that
/// hasn't been closed yet.
unsafe fn read_signer(data: &WINTRUST_DATA) -> Option<Signer> {
    // SAFETY: state handle is live per the function contract.
    let provider = unsafe { WTHelperProvDataFromStateData(data.hWVTStateData) };
    if provider.is_null() {
        return None;
    }
    // SAFETY: `provider` is non-null; signer index 0, not a countersigner.
    let signer = unsafe { WTHelperGetProvSignerFromChain(provider, 0, false, 0) };
    if signer.is_null() {
        return None;
    }
    // SAFETY: `signer` is non-null and owned by the provider state.
    let chain_context = unsafe { (*signer).pChainContext };
    if chain_context.is_null() {
        return None;
    }
    // SAFETY: chain context and its arrays are valid while the state is open; each pointer is
    // null-checked and bounded by the counts the structs report.
    unsafe {
        if (*chain_context).cChain == 0 {
            return None;
        }
        let chain = *(*chain_context).rgpChain;
        if chain.is_null() || (*chain).cElement == 0 {
            return None;
        }
        let count = (*chain).cElement as usize;
        let leaf = (**(*chain).rgpElement).pCertContext;
        let root = (**(*chain).rgpElement.add(count - 1)).pCertContext;

        Some(Signer { publisher: cert_name(leaf), root_name: cert_name(root) })
    }
}

/// Simple display name (usually the CN) of a certificate.
///
/// # Safety
/// `cert` must be null or point at a live `CERT_CONTEXT`.
unsafe fn cert_name(cert: *const CERT_CONTEXT) -> Option<String> {
    if cert.is_null() {
        return None;
    }
    let mut buffer = [0u16; 256];
    // SAFETY: `cert` is non-null and live; `buffer` is writable.
    let len = unsafe { CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, Some(&mut buffer)) };
    // `len` includes the terminating NUL.
    (len > 1).then(|| String::from_utf16_lossy(&buffer[..len as usize - 1]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn system32(file: &str) -> PathBuf {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_owned());
        PathBuf::from(root).join("System32").join(file)
    }

    #[test]
    fn result_codes_are_classified() {
        assert_eq!(classify(0), Outcome::Valid);
        assert_eq!(classify(0x800B_0100_u32 as i32), Outcome::NoSignature); // TRUST_E_NOSIGNATURE
        assert_eq!(classify(0x800B_0003_u32 as i32), Outcome::NoSignature); // SUBJECT_FORM_UNKNOWN
        assert_eq!(classify(0x800B_0109_u32 as i32), Outcome::Invalid); // CERT_E_UNTRUSTEDROOT
        assert_eq!(classify(0x800B_0111_u32 as i32), Outcome::Invalid); // EXPLICIT_DISTRUST
        assert_eq!(classify(0x8009_6010_u32 as i32), Outcome::Invalid); // TRUST_E_BAD_DIGEST
        assert_eq!(classify(0x8009_2003_u32 as i32), Outcome::Unknown); // CRYPT_E_FILE_ERROR
        assert_eq!(classify(0x8007_0020_u32 as i32), Outcome::Unknown); // sharing violation
    }

    #[test]
    fn identity_verification_root_is_not_first_party_microsoft() {
        assert!(!MICROSOFT_ROOTS.contains(&"Microsoft Identity Verification Root Certificate Authority 2020"));
        assert!(MICROSOFT_ROOTS.contains(&"Microsoft Root Certificate Authority 2010"));
    }

    #[test]
    fn catalog_signed_system_binary_is_signed_by_microsoft() {
        let info = verify(&system32("cmd.exe"));
        assert_eq!(info.status, SignatureStatus::Signed, "{info:?}");
        assert!(info.microsoft_rooted, "{info:?}");
        assert!(info.publisher.is_some());
    }

    #[test]
    fn embedded_or_catalog_signed_dll_is_signed() {
        let info = verify(&system32("ntdll.dll"));
        assert_eq!(info.status, SignatureStatus::Signed, "{info:?}");
    }

    #[test]
    fn unsigned_test_binary_is_unsigned() {
        // The test executable itself is a freshly linked, unsigned PE.
        let exe = std::env::current_exe().expect("current_exe");
        let info = verify(&exe);
        assert_eq!(info.status, SignatureStatus::Unsigned, "{info:?}");
    }

    #[test]
    fn missing_file_is_unknown() {
        let info = verify(Path::new("C:\\definitely\\not\\here.exe"));
        assert_eq!(info.status, SignatureStatus::Unknown);
    }

    #[test]
    fn copy_of_catalog_signed_binary_still_verifies() {
        let dir = std::env::temp_dir().join("optimizer-sig-test");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let copy = dir.join("svchost.exe");
        std::fs::copy(system32("cmd.exe"), &copy).expect("copy");
        let info = verify(&copy);
        let _ = std::fs::remove_file(&copy);
        assert_eq!(info.status, SignatureStatus::Signed, "{info:?}");
    }
}
