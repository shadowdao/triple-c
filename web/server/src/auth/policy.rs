//! Who the provider's users are to this service.

use crate::config::OidcConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// With the reason, for the operator and not for the visitor: it says
    /// which setting decided.
    Refuse(&'static str),
    Admit {
        is_admin: bool,
    },
}

/// Whether someone the provider vouches for may come in, and as what.
///
/// Admins need not be in the allowed group. An allowed group that is set
/// counts even if everyone is allowed: the narrower setting wins.
pub fn decide(cfg: &OidcConfig, subject: &str, groups: &[String]) -> Decision {
    let is_in = |group: &Option<String>| group.as_ref().is_some_and(|name| groups.contains(name));
    if cfg.admin_subject.as_deref() == Some(subject) || is_in(&cfg.admin_group) {
        return Decision::Admit { is_admin: true };
    }
    match cfg.allowed_group {
        Some(_) if is_in(&cfg.allowed_group) => Decision::Admit { is_admin: false },
        Some(_) => Decision::Refuse("not in TCW_ALLOWED_GROUP"),
        None if cfg.allow_all_users => Decision::Admit { is_admin: false },
        None => Decision::Refuse("neither TCW_ALLOWED_GROUP nor TCW_ALLOW_ALL_USERS is set"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADMIN: Decision = Decision::Admit { is_admin: true };
    const USER: Decision = Decision::Admit { is_admin: false };

    /// Allowed group `staff`, admin group `admins`.
    fn cfg() -> OidcConfig {
        OidcConfig {
            issuer: "https://id.example.com".into(),
            client_id: "triple-c".into(),
            client_secret: "unused".into(),
            groups_claim: "groups".into(),
            allowed_group: Some("staff".into()),
            admin_group: Some("admins".into()),
            admin_subject: None,
            allow_all_users: false,
        }
    }

    fn decide(cfg: &OidcConfig, groups: &[&str]) -> Decision {
        let groups: Vec<String> = groups.iter().map(|group| group.to_string()).collect();
        super::decide(cfg, "sub-1", &groups)
    }

    fn is_refused(decision: Decision) -> bool {
        matches!(decision, Decision::Refuse(_))
    }

    #[test]
    fn no_allowed_group_refuses_everyone() {
        let cfg = OidcConfig {
            allowed_group: None,
            ..cfg()
        };
        assert!(is_refused(decide(&cfg, &[])));
        assert!(is_refused(decide(&cfg, &["staff"])));
    }

    #[test]
    fn allow_all_admits_as_ordinary_user() {
        let cfg = OidcConfig {
            allowed_group: None,
            allow_all_users: true,
            ..cfg()
        };
        assert_eq!(decide(&cfg, &[]), USER);
        assert_eq!(decide(&cfg, &["staff"]), USER);
        assert_eq!(decide(&cfg, &["admins"]), ADMIN);
    }

    #[test]
    fn an_allowed_group_counts_even_with_allow_all() {
        let cfg = OidcConfig {
            allow_all_users: true,
            ..cfg()
        };
        assert!(is_refused(decide(&cfg, &["others"])));
        assert_eq!(decide(&cfg, &["staff"]), USER);
    }

    #[test]
    fn member_is_admitted() {
        assert_eq!(decide(&cfg(), &["others", "staff"]), USER);
    }

    #[test]
    fn non_member_is_refused() {
        assert!(is_refused(decide(&cfg(), &[])));
        assert!(is_refused(decide(&cfg(), &["others"])));
    }

    #[test]
    fn admin_group_admits_and_makes_admin() {
        assert_eq!(decide(&cfg(), &["admins"]), ADMIN);
        assert_eq!(decide(&cfg(), &["staff", "admins"]), ADMIN);
    }

    #[test]
    fn admin_subject_works_without_groups() {
        let with_subject = |subject: &str| OidcConfig {
            admin_group: None,
            admin_subject: Some(subject.into()),
            ..cfg()
        };
        assert_eq!(decide(&with_subject("sub-1"), &[]), ADMIN);
        assert!(is_refused(decide(&with_subject("sub-2"), &[])));
        assert!(is_refused(decide(&with_subject("SUB-1"), &[])));
    }

    #[test]
    fn group_match_is_exact() {
        for group in ["Admins", "admins ", "admin", "admins2", "Staff", ""] {
            assert!(is_refused(decide(&cfg(), &[group])), "{group:?}");
        }
    }
}
