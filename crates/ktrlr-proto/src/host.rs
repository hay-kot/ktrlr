/// The name of this computer, for people to read.
/// `KTRLR_HOST_NAME` replaces it, so screenshots and recordings never show the real computer's name.
pub fn host_name() -> String {
    if let Some(name) = std::env::var("KTRLR_HOST_NAME").ok().map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()) {
        return name;
    }
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: the buffer is valid for its length, and gethostname writes at most that many bytes.
        let ok = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0;
        if ok {
            let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
            let name = String::from_utf8_lossy(&buf[..end]).trim().to_owned();
            if !name.is_empty() {
                return name;
            }
        }
    }
    // Windows has no gethostname in std; COMPUTERNAME is the NetBIOS name Windows sets for the computer.
    std::env::var("COMPUTERNAME").ok().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "unknown".to_owned())
}
