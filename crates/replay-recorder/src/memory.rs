/// One field out of a BYOND struct. Only for addresses BYOND itself handed
/// over or that sit inside a struct it handed over.
pub unsafe fn read<T: Copy>(address: usize) -> T {
	unsafe { (address as *const T).read_unaligned() }
}
