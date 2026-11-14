//! Owner-only files (API token, layout with window titles).
//!
//! * Unix: mode 0600.
//! * Windows: a *protected* DACL (no inherited entries) with exactly one allow entry, for the current user.
//!   Without this a file in the user's profile inherits read access for other local users/groups.
//!
//! `create_private` makes the file owner-only **before** the secret is written into it.

use std::io;
use std::path::Path;

/// Create (or truncate) `path`, make it owner-only, then write `bytes`.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    #[cfg(unix)]
    let mut f = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?
    };
    #[cfg(not(unix))]
    let mut f = {
        let f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(path)?;
        restrict_to_owner(path)?; // before any secret byte is written
        f
    };
    f.write_all(bytes)
}

/// Make an existing file owner-only.
pub fn restrict_to_owner(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
    }
    #[cfg(windows)]
    {
        win::restrict(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Ok(())
    }
}

/// True when only the owner (current user) can access the file.
pub fn is_owner_only(path: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Ok(std::fs::metadata(path)?.permissions().mode() & 0o077 == 0)
    }
    #[cfg(windows)]
    {
        win::is_owner_only(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Ok(true)
    }
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL, WIN32_ERROR};
    use windows::Win32::Security::Authorization::{GetNamedSecurityInfoW, SetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows::Win32::Security::{
        AclSizeInformation, AddAccessAllowedAce, EqualSid, GetAce, GetAclInformation, GetLengthSid, GetSecurityDescriptorControl,
        GetTokenInformation, InitializeAcl, TokenUser, ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, ACL_SIZE_INFORMATION, DACL_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, TOKEN_QUERY, TOKEN_USER,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    const FILE_ALL_ACCESS: u32 = 0x001F_01FF;
    const SE_DACL_PROTECTED: u16 = 0x1000;

    fn wide(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }

    fn werr(e: WIN32_ERROR) -> io::Result<()> {
        if e.0 == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(e.0 as i32))
        }
    }

    /// The current user's TOKEN_USER (the SID lives inside the same buffer, so keep the buffer alive).
    fn current_user() -> io::Result<Vec<u8>> {
        // SAFETY: plain Win32 calls with correctly sized buffers; the token handle is closed.
        unsafe {
            let mut tok = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
            let mut len = 0u32;
            let _ = GetTokenInformation(tok, TokenUser, None, 0, &mut len);
            let mut buf = vec![0u8; len as usize];
            let r = GetTokenInformation(tok, TokenUser, Some(buf.as_mut_ptr() as *mut c_void), len, &mut len);
            let _ = CloseHandle(tok);
            r.map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
            Ok(buf)
        }
    }

    fn sid_of(buf: &[u8]) -> PSID {
        // SAFETY: `buf` came from GetTokenInformation(TokenUser); the buffer may be unaligned, hence read_unaligned.
        unsafe { (buf.as_ptr() as *const TOKEN_USER).read_unaligned().User.Sid }
    }

    pub fn restrict(path: &Path) -> io::Result<()> {
        let user = current_user()?;
        let sid = sid_of(&user);
        // SAFETY: the ACL buffer is sized for the header plus one ACE with this SID; every pointer outlives the call.
        unsafe {
            let ace_len = std::mem::size_of::<ACCESS_ALLOWED_ACE>() - std::mem::size_of::<u32>() + GetLengthSid(sid) as usize;
            let size = (std::mem::size_of::<ACL>() + ace_len + 3) & !3;
            let mut acl = vec![0u32; size / 4 + 1];
            let pacl = acl.as_mut_ptr() as *mut ACL;
            InitializeAcl(pacl, (acl.len() * 4) as u32, ACL_REVISION).map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
            AddAccessAllowedAce(pacl, ACL_REVISION, FILE_ALL_ACCESS, sid).map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
            let w = wide(path);
            // PROTECTED: do not inherit the parent folder's entries (which grant other users read access)
            werr(SetNamedSecurityInfoW(
                PCWSTR(w.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(pacl),
                None,
            ))
        }
    }

    pub fn is_owner_only(path: &Path) -> io::Result<bool> {
        let user = current_user()?;
        let me = sid_of(&user);
        let w = wide(path);
        // SAFETY: out-pointers are valid; the security descriptor returned by the system is freed with LocalFree.
        unsafe {
            let mut dacl: *mut ACL = std::ptr::null_mut();
            let mut sd = PSECURITY_DESCRIPTOR::default();
            werr(GetNamedSecurityInfoW(PCWSTR(w.as_ptr()), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, None, None, Some(&mut dacl), None, &mut sd))?;
            let result = (|| -> io::Result<bool> {
                let mut control = 0u16;
                let mut rev = 0u32;
                GetSecurityDescriptorControl(sd, &mut control, &mut rev).map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
                if control & SE_DACL_PROTECTED == 0 || dacl.is_null() {
                    return Ok(false); // inherits from the folder, or a NULL DACL (= everyone)
                }
                let mut info = ACL_SIZE_INFORMATION::default();
                GetAclInformation(dacl, &mut info as *mut _ as *mut c_void, std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32, AclSizeInformation)
                    .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
                if info.AceCount != 1 {
                    return Ok(false);
                }
                let mut ace: *mut c_void = std::ptr::null_mut();
                GetAce(dacl, 0, &mut ace).map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
                let a = ace as *const ACCESS_ALLOWED_ACE;
                if (*a).Header.AceType != 0 {
                    return Ok(false); // not an ACCESS_ALLOWED ace
                }
                let ace_sid = PSID(std::ptr::addr_of!((*a).SidStart) as *mut c_void);
                Ok(EqualSid(ace_sid, me).is_ok())
            })();
            let _ = LocalFree(Some(HLOCAL(sd.0)));
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("glasses-private-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn write_private_is_owner_only_with_the_content_intact() {
        let d = tmp("write");
        let p = d.join("secret");
        write_private(&p, b"hunter2").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"hunter2");
        assert!(is_owner_only(&p).unwrap());
        // overwriting keeps it private
        write_private(&p, b"x").unwrap();
        assert!(is_owner_only(&p).unwrap());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn an_open_file_is_restricted_after_the_fact() {
        let d = tmp("restrict");
        let p = d.join("f");
        std::fs::write(&p, "a").unwrap(); // default permissions / inherited ACL
        restrict_to_owner(&p).unwrap();
        assert!(is_owner_only(&p).unwrap());
        assert_eq!(std::fs::read(&p).unwrap(), b"a", "the owner can still read it");
        let _ = std::fs::remove_dir_all(d);
    }

    /// Independent cross-check with the OS's own tool (icacls): exactly one principal, the current user, no
    /// inherited entries, none of the broad groups.
    #[cfg(windows)]
    #[test]
    fn icacls_agrees_the_file_is_current_user_only() {
        let d = tmp("icacls");
        let p = d.join("token");
        write_private(&p, b"secret").unwrap();
        let out = std::process::Command::new("icacls").arg(&p).output().expect("icacls runs on Windows");
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let user = std::env::var("USERNAME").expect("USERNAME");
        let entries: Vec<&str> = text.lines().filter(|l| l.contains(":(")).collect();
        let mut all: Vec<String> = Vec::new();
        for l in text.lines() {
            // the first line is "<path> <principal>:(perms)"; later lines are indented "<principal>:(perms)"
            if let Some(i) = l.find(":(") {
                let head = &l[..i];
                let who = head.rsplit(['\\', ' ']).next().unwrap_or(head);
                all.push(format!("{who}|{}", &l[i..]));
            }
        }
        assert_eq!(entries.len(), 1, "exactly one ACL entry, got:\n{text}");
        assert!(all[0].starts_with(&format!("{user}|")), "the entry is for {user}, got:\n{text}");
        assert!(!all[0].contains("(I)"), "no inherited entries, got:\n{text}");
        for bad in ["Everyone", "Users", "Authenticated Users", "Administrators", "SYSTEM"] {
            assert!(!text.replace(&p.to_string_lossy().to_string(), "").contains(bad), "{bad} must not appear, got:\n{text}");
        }
        let _ = std::fs::remove_dir_all(d);
    }
}
