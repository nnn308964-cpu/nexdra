//! The interpreter lookup lives in the kernel (extensions need it too); this keeps the old path working.
pub use nexdra_kernel::pyfind::find_python;
