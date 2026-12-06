/// The users who installed the Windows 11 camera, kept as SIDs in the source's machine-wide
/// registration. Only they, the Frame Server and administrators may open the frame slot.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Users(Vec<String>);

impl Users {
    pub fn parse(text: &str) -> Users {
        Users(
            text.split(';')
                .filter(|s| Users::is_sid(s))
                .map(str::to_string)
                .collect(),
        )
    }

    pub fn is_sid(text: &str) -> bool {
        text.strip_prefix("S-1-").is_some_and(|rest| {
            rest.split('-')
                .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
    }

    pub fn contains(&self, sid: &str) -> bool {
        self.0.iter().any(|s| s == sid)
    }

    pub fn with(mut self, sid: &str) -> Users {
        if Users::is_sid(sid) && !self.contains(sid) {
            self.0.push(sid.to_string());
        }
        self
    }

    pub fn without(mut self, sid: &str) -> Users {
        self.0.retain(|s| s != sid);
        self
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn text(&self) -> String {
        self.0.join(";")
    }

    pub fn sddl(&self) -> String {
        let mut sddl = String::from("D:P(A;;GA;;;SY)(A;;GA;;;LS)(A;;GA;;;BA)");
        for sid in &self.0 {
            sddl += &format!("(A;;GRGW;;;{sid})");
        }
        sddl
    }
}

#[cfg(test)]
mod tests {
    use super::Users;

    const A: &str = "S-1-5-21-1111-2222-3333-1001";
    const B: &str = "S-1-5-21-1111-2222-3333-1002";

    #[test]
    fn keeps_only_well_formed_sids() {
        let users = Users::parse(&format!("{A};;S-1-;x;S-1-5-a;(A;;GA;;;WD);{B}"));
        assert_eq!(users.text(), format!("{A};{B}"));
    }

    #[test]
    fn adding_twice_keeps_one_and_removing_empties() {
        let users = Users::default().with(A).with(A).with("not a sid");
        assert_eq!(users.text(), A);
        assert!(users.without(A).is_empty());
    }

    #[test]
    fn grants_read_and_write_only_to_the_listed_users() {
        let sddl = Users::parse(A).sddl();
        assert_eq!(
            sddl,
            format!("D:P(A;;GA;;;SY)(A;;GA;;;LS)(A;;GA;;;BA)(A;;GRGW;;;{A})")
        );
        assert!(!sddl.contains(";IU)") && !sddl.contains(";WD)"));
    }
}
