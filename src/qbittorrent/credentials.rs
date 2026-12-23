use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct Login {
    pub port: u16,
    #[serde(flatten)]
    pub auth: Credentials,
}

// Keep the original {port, user, password} Credential Manager format readable.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub enum Credentials {
    Password { user: String, password: String },
    ApiKey { api_key: String },
}

#[cfg(windows)]
pub use vault::{forget, load, save};

#[cfg(windows)]
mod vault {
    use super::*;
    use windows::Win32::Foundation::ERROR_NOT_FOUND;
    use windows::Win32::Security::Credentials::*;
    use windows::core::{PCWSTR, PWSTR, w};

    const TARGET: PCWSTR = w!("Torclioa/qBittorrent/127.0.0.1");

    pub fn save(login: &Login) -> Result<()> {
        let mut blob = serde_json::to_vec(login)?;
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(TARGET.0.cast_mut()),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            CredentialBlobSize: blob.len().try_into()?,
            CredentialBlob: blob.as_mut_ptr(),
            ..Default::default()
        };
        // SAFETY: the target and the sized byte buffer outlive the synchronous write.
        unsafe { CredWriteW(&credential, 0)? };
        Ok(())
    }

    pub fn load() -> Result<Option<Login>> {
        let mut credential = std::ptr::null_mut();
        // SAFETY: CredRead allocates one credential with an embedded blob.
        // Deserialize into owned strings before releasing it, including on error.
        unsafe {
            if let Err(e) = CredReadW(TARGET, CRED_TYPE_GENERIC, None, &mut credential) {
                if e.code() == ERROR_NOT_FOUND.to_hresult() {
                    return Ok(None);
                }
                return Err(e.into());
            }
            let data = &*credential;
            let bytes = if data.CredentialBlob.is_null() {
                &[][..]
            } else {
                std::slice::from_raw_parts(data.CredentialBlob, data.CredentialBlobSize as usize)
            };
            let login = serde_json::from_slice(bytes);
            CredFree(credential.cast());
            Ok(Some(login?))
        }
    }

    pub fn forget() -> Result<()> {
        // SAFETY: only this app's fixed, NUL-terminated generic target is deleted.
        if let Err(e) = unsafe { CredDeleteW(TARGET, CRED_TYPE_GENERIC, None) }
            && e.code() != ERROR_NOT_FOUND.to_hresult()
        {
            return Err(e.into());
        }
        Ok(())
    }
}

#[cfg(not(windows))]
pub fn load() -> Result<Option<Login>> {
    Ok(None)
}
#[cfg(not(windows))]
pub fn save(_: &Login) -> Result<()> {
    anyhow::bail!("Remembering login requires Windows")
}
#[cfg(not(windows))]
pub fn forget() -> Result<()> {
    Ok(())
}
