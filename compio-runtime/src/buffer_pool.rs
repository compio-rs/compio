use std::{borrow::Borrow, cell::RefCell, io, rc::Rc};

use compio_driver::{BufferPool, BufferPoolConfig, Proactor};

/// Runtime-level manager for multiple [`BufferPool`]s owned by the proactor.
#[derive(Clone)]
pub struct BufferGroup {
    driver: Rc<RefCell<Proactor>>,
}

impl BufferGroup {
    pub(crate) fn new(driver: Rc<RefCell<Proactor>>) -> Self {
        Self { driver }
    }

    /// Get the default [`BufferPool`] (lazily initialized).
    pub fn default_pool(&self) -> io::Result<BufferPool> {
        self.driver.borrow_mut().buffer_group().default_pool()
    }

    /// Claim and register a new custom [`BufferPool`] with the given config.
    pub fn claim(&self, config: impl Borrow<BufferPoolConfig>) -> io::Result<BufferPool> {
        self.driver.borrow_mut().buffer_group().claim(config)
    }

    /// Evict a previously claimed [`BufferPool`], releasing its resources and
    /// invalidating any existing bindings to it.
    pub fn evict(&self, pool: BufferPool) -> io::Result<()> {
        self.driver.borrow_mut().buffer_group().evict(pool)
    }
}
