use super::Command;
use anyhow::{Result, bail};
use serde_json::Value;
use std::path::Path;

#[cfg(not(windows))]
pub fn client(_: &Path, _: &Command) -> Result<Value> {
    bail!("Windows named pipes require Windows")
}
#[cfg(not(windows))]
pub fn serve(_: &Path, _: impl Fn(Command, &str) -> Result<Value> + Sync) -> Result<()> {
    bail!("Windows named pipes require Windows")
}

#[cfg(windows)]
pub use pipe::{client, serve};
#[cfg(windows)]
mod pipe {
    use super::*;
    use anyhow::{Context, ensure};
    use serde::{Serialize, de::DeserializeOwned};
    use serde_json::json;
    use std::{
        fs::{self, File},
        io::{self, Read, Write},
        mem::size_of,
        os::windows::{
            fs::OpenOptionsExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        ptr::null_mut,
    };
    use windows_sys::Win32::{
        Foundation::*,
        Security::{Authorization::*, *},
        Storage::FileSystem::*,
        System::{Pipes::*, Threading::*},
    };

    const LIMIT: usize = 8 * 1024 * 1024;
    fn pipe_name(dir: &Path) -> Result<String> {
        let id = fs::read_to_string(dir.join("channel.id"))?;
        ensure!(
            id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'),
            "invalid channel id"
        );
        Ok(format!(r"\\.\pipe\PatchKeep-{id}"))
    }
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }
    fn check(ok: i32) -> Result<()> {
        if ok == 0 {
            Err(io::Error::last_os_error().into())
        } else {
            Ok(())
        }
    }
    fn send(file: &mut File, value: &impl Serialize) -> Result<()> {
        let bytes = serde_json::to_vec(value)?;
        ensure!(bytes.len() <= LIMIT, "IPC message too large");
        file.write_all(&(bytes.len() as u32).to_le_bytes())?;
        file.write_all(&bytes)?;
        Ok(())
    }
    fn recv<T: DeserializeOwned>(file: &mut File) -> Result<T> {
        let mut prefix = [0; 4];
        file.read_exact(&mut prefix)?;
        let len = u32::from_le_bytes(prefix) as usize;
        ensure!(len <= LIMIT, "IPC message too large");
        let mut buf = vec![0; len];
        file.read_exact(&mut buf)?;
        Ok(serde_json::from_slice(&buf)?)
    }
    fn peer_sid(file: &File) -> Result<String> {
        // Capture the token while impersonating. Do all application work after reverting.
        unsafe {
            check(ImpersonateNamedPipeClient(file.as_raw_handle()))?;
            let mut raw = null_mut();
            let opened = check(OpenThreadToken(
                GetCurrentThread(),
                TOKEN_QUERY,
                1,
                &mut raw,
            ));
            if RevertToSelf() == 0 {
                std::process::abort();
            }
            opened?;
            let token = OwnedHandle::from_raw_handle(raw);
            let mut size = 0;
            GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut size);
            ensure!(size > 0, "missing client token");
            let mut buffer = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
            check(GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                buffer.as_mut_ptr().cast(),
                size,
                &mut size,
            ))?;
            let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
            let mut s = null_mut();
            check(ConvertSidToStringSidW(user.User.Sid, &mut s))?;
            let mut len = 0;
            while *s.add(len) != 0 {
                len += 1;
            }
            let result = String::from_utf16(std::slice::from_raw_parts(s, len));
            LocalFree(s.cast());
            Ok(result?)
        }
    }
    pub fn client(dir: &Path, cmd: &Command) -> Result<Value> {
        let name = pipe_name(dir)?;
        let open = || {
            File::options()
                .read(true)
                .write(true)
                .access_mode(GENERIC_READ | GENERIC_WRITE | READ_CONTROL)
                .security_qos_flags(SECURITY_IDENTIFICATION)
                .open(&name)
        };
        let mut pipe = match open() {
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                unsafe { check(WaitNamedPipeW(wide(&name).as_ptr(), 3000))? };
                open()
            }
            result => result,
        }
        .context("start the management daemon, then retry")?;
        unsafe {
            let mut desc = null_mut();
            let mut owner = null_mut();
            let code = GetSecurityInfo(
                pipe.as_raw_handle(),
                SE_KERNEL_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                null_mut(),
                null_mut(),
                &mut desc,
            );
            ensure!(code == 0, "cannot authenticate the local pipe owner");
            let trusted = IsWellKnownSid(owner, WinBuiltinAdministratorsSid) != 0;
            LocalFree(desc);
            ensure!(trusted, "unexpected pipe owner");
        }
        send(&mut pipe, &json!({"version":1,"command":cmd}))?;
        let response: Value = recv(&mut pipe)?;
        ensure!(response["version"] == 1, "unsupported IPC response");
        if let Some(e) = response.get("error") {
            bail!("{}", e.as_str().unwrap_or("daemon rejected request"));
        }
        response
            .get("value")
            .cloned()
            .context("invalid IPC response")
    }
    fn instance(name: &[u16], first: bool, sddl: &str) -> Result<File> {
        unsafe {
            let mut descriptor = null_mut();
            check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(sddl).as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            ))?;
            let attrs = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            let raw = CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX
                    | if first {
                        FILE_FLAG_FIRST_PIPE_INSTANCE
                    } else {
                        0
                    },
                PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                65536,
                65536,
                0,
                &attrs,
            );
            let err = io::Error::last_os_error();
            LocalFree(descriptor);
            if raw == INVALID_HANDLE_VALUE {
                return Err(err.into());
            }
            Ok(File::from_raw_handle(raw))
        }
    }
    pub fn serve(
        dir: &Path,
        handler: impl Fn(Command, &str) -> Result<Value> + Sync,
    ) -> Result<()> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Frame {
            version: u32,
            command: Command,
        }

        let name = wide(&pipe_name(dir)?);
        const ADMIN_ONLY: &str = "O:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)";
        let mut next = instance(&name, true, ADMIN_ONLY)?;
        std::thread::scope(|scope| {
            loop {
                let mut pipe = next;
                unsafe {
                    if ConnectNamedPipe(pipe.as_raw_handle(), null_mut()) == 0 {
                        match GetLastError() {
                            ERROR_PIPE_CONNECTED => {}
                            ERROR_NO_DATA => {
                                DisconnectNamedPipe(pipe.as_raw_handle());
                                next = pipe;
                                continue;
                            }
                            _ => return Err(io::Error::last_os_error().into()),
                        }
                    }
                }
                next = instance(&name, false, ADMIN_ONLY)?;
                let handler = &handler;
                scope.spawn(move || {
                    let response = (|| -> Result<Value> {
                        let frame: Frame = recv(&mut pipe)?;
                        ensure!(frame.version == 1, "unsupported IPC version");
                        handler(frame.command, &peer_sid(&pipe)?)
                    })();
                    let msg = match response {
                        Ok(v) => json!({"version":1,"value":v}),
                        Err(e) => json!({"version":1,"error":e.to_string()}),
                    };
                    if send(&mut pipe, &msg).is_ok() {
                        unsafe {
                            FlushFileBuffers(pipe.as_raw_handle());
                        }
                    }
                    unsafe {
                        DisconnectNamedPipe(pipe.as_raw_handle());
                    }
                });
            }
        })
    }
    #[cfg(test)]
    #[test]
    fn local_pipe_frames_and_identifies_a_real_windows_client() -> Result<()> {
        // The test uses the default owner. Running it requires no elevation.
        let address = format!(r"\\.\pipe\PatchKeep-test-{}", std::process::id());
        let sddl = "D:P(A;;GA;;;OW)(A;;GA;;;SY)(A;;GA;;;BA)";
        let mut server = instance(&wide(&address), true, sddl)?;
        ensure!(
            instance(&wide(&address), true, sddl).is_err(),
            "name claimed twice"
        );
        std::thread::scope(|scope| -> Result<()> {
            let client = scope.spawn(move || -> Result<Value> {
                let mut file = File::options()
                    .read(true)
                    .write(true)
                    .security_qos_flags(SECURITY_IDENTIFICATION)
                    .open(address)?;
                send(&mut file, &json!({"version":1,"probe":"test"}))?;
                recv(&mut file)
            });
            unsafe {
                if ConnectNamedPipe(server.as_raw_handle(), null_mut()) == 0
                    && GetLastError() != ERROR_PIPE_CONNECTED
                {
                    return Err(io::Error::last_os_error().into());
                }
            }
            let msg: Value = recv(&mut server)?;
            let sid = peer_sid(&server)?;
            ensure!(
                sid.starts_with("S-1-") && msg["probe"] == "test",
                "missing peer identity or frame"
            );
            send(&mut server, &json!({"version":1,"sid":sid}))?;
            ensure!(client.join().unwrap()?["sid"] == sid, "wrong reply");
            Ok(())
        })
    }
}
