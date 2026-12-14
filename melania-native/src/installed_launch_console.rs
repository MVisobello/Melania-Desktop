//! Kernel-console identity for a user-selected native login.
//!
//! Logind supplies the caller's authenticated seat and VT. This guard
//! compares those claims with kernel readback and, after acquisition, the
//! actual libseat seat. It doesn't acquire a seat or authorize rendering.

/// VT numbers are bounded by Linux/logind before constructing a device path.
pub(crate) fn checked_tty(vt: u32) -> Result<String, &'static str> {
    if !(1..=63).contains(&vt) {
        return Err("installed compositor login has no valid Linux VT");
    }
    Ok(format!("tty{vt}"))
}

pub(crate) fn verify_active_console(
    login_seat: &str,
    login_vt: u32,
    acquired_seat: Option<&str>,
    active_vt: &str,
) -> Result<(), &'static str> {
    let tty = checked_tty(login_vt)?;
    if login_seat.is_empty()
        || acquired_seat.is_some_and(|seat| seat != login_seat)
        || active_vt.trim_end_matches('\n') != tty
    {
        return Err("installed compositor login does not own this seat and active VT");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preflight_checks_kernel_console_without_claiming_an_acquired_seat() {
        assert!(verify_active_console("seat0", 2, None, "tty2\n").is_ok());
        assert!(verify_active_console("seat0", 2, None, "tty20\n").is_err());
        assert!(verify_active_console("seat0", 2, None, " tty2\n").is_err());
    }

    #[test]
    fn reject_a_different_acquired_seat_or_switched_console() {
        assert!(verify_active_console("seat0", 2, Some("seat0"), "tty2").is_ok());
        assert!(verify_active_console("seat0", 2, Some("seat1"), "tty2").is_err());
        assert!(verify_active_console("seat0", 2, Some("seat0"), "tty3").is_err());
        assert!(verify_active_console("", 2, Some(""), "tty2").is_err());
    }

    #[test]
    fn rejections_include_out_of_range_vts() {
        assert!(verify_active_console("seat0", 0, None, "tty0").is_err());
        assert!(verify_active_console("seat0", 64, None, "tty64").is_err());
    }
}
