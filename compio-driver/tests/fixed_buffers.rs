use std::io::{self, IoSliceMut};

use compio_driver::Proactor;

#[test]
fn register_unregister() {
    let mut first = [0u8; 4096];
    let mut second = [0u8; 4096];
    let bufs = [IoSliceMut::new(&mut first), IoSliceMut::new(&mut second)];
    let driver = Proactor::new().unwrap();
    // SAFETY: Both buffers stay in place and outlive the driver, even on panic.
    let register = || unsafe { driver.register_buffers(&bufs) };

    #[cfg(io_uring)]
    if driver.driver_type().is_iouring() {
        register().unwrap();
        assert_eq!(register().unwrap_err().raw_os_error(), Some(libc::EBUSY));
        driver.unregister_buffers().unwrap();
        register().unwrap();
        driver.unregister_buffers().unwrap();
        return;
    }

    assert_eq!(register().unwrap_err().kind(), io::ErrorKind::Unsupported);
    assert_eq!(
        driver.unregister_buffers().unwrap_err().kind(),
        io::ErrorKind::Unsupported
    );
}
