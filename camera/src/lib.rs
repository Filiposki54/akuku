#[cfg(test)]
extern crate self as akuku_camera;

pub mod frame;
pub mod picture;
pub mod users;
#[cfg(test)]
pub(crate) mod verify;

#[cfg(windows)]
mod com;
#[cfg(windows)]
mod filter;
#[cfg(windows)]
mod install;
#[cfg(windows)]
mod shm;
#[cfg(windows)]
mod source;
#[cfg(windows)]
pub use install::VirtualCamera;
#[cfg(windows)]
pub use shm::{Channel, Mapping, ReaderMapping, Registration, WriterMapping};

pub const NAME: &str = "Akuku";
pub const CLSID: u128 = 0x8915de76_b430_43ea_bfeb_a51f371dfb48;
pub const CLSID_TEXT: &str = "{8915DE76-B430-43EA-BFEB-A51F371DFB48}";
pub const SOURCE_CLSID: u128 = 0x8363b8fa_f925_41f4_81c5_a4e562760e1e;
pub const SOURCE_CLSID_TEXT: &str = "{8363B8FA-F925-41F4-81C5-A4E562760E1E}";

#[cfg(test)]
mod tests {
    fn number(text: &str) -> u128 {
        let digits: String = text.chars().filter(char::is_ascii_hexdigit).collect();
        u128::from_str_radix(&digits, 16).unwrap()
    }

    #[test]
    fn clsid_texts_match_the_numbers() {
        assert_eq!(number(super::CLSID_TEXT), super::CLSID);
        assert_eq!(number(super::SOURCE_CLSID_TEXT), super::SOURCE_CLSID);
    }
}
