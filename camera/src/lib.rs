pub mod frame;
pub mod picture;

#[cfg(windows)]
mod filter;
#[cfg(windows)]
mod shm;
#[cfg(windows)]
pub use shm::{Mapping, ReaderMapping, Registration, WriterMapping};

pub const NAME: &str = "Akuku";
pub const CLSID: u128 = 0x8915de76_b430_43ea_bfeb_a51f371dfb48;
pub const CLSID_TEXT: &str = "{8915DE76-B430-43EA-BFEB-A51F371DFB48}";

#[cfg(test)]
mod tests {
    #[test]
    fn clsid_text_matches_the_number() {
        let digits: String = super::CLSID_TEXT.chars().filter(char::is_ascii_hexdigit).collect();
        assert_eq!(u128::from_str_radix(&digits, 16), Ok(super::CLSID));
    }
}
