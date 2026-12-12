use serde::{Deserialize, Serialize};

/// Authenticated YouTube Music account profile metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserProfile {
    pub name: String,
    pub handle: Option<String>,
    pub email: Option<String>,
    pub avatar_url: Option<String>,
}

/// High-level authentication state shared between backend and UI.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthState {
    #[default]
    SignedOut,
    SigningIn {
        browser_name: String,
    },
    SignedIn(Option<UserProfile>),
    Expired,
}

impl AuthState {
    #[must_use]
    pub const fn is_signed_in(&self) -> bool {
        matches!(self, Self::SignedIn(_))
    }

    #[must_use]
    pub const fn is_signing_in(&self) -> bool {
        matches!(self, Self::SigningIn { .. })
    }

    #[must_use]
    pub const fn is_expired(&self) -> bool {
        matches!(self, Self::Expired)
    }

    #[must_use]
    pub fn profile(&self) -> Option<&UserProfile> {
        match self {
            Self::SignedOut | Self::SigningIn { .. } | Self::Expired => None,
            Self::SignedIn(profile) => profile.as_ref(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_state_helpers_reflect_variant() {
        let out = AuthState::SignedOut;
        assert!(!out.is_signed_in());
        assert!(!out.is_signing_in());
        assert!(!out.is_expired());
        assert!(out.profile().is_none());

        let signing_in = AuthState::SigningIn {
            browser_name: "Microsoft Edge".to_owned(),
        };
        assert!(!signing_in.is_signed_in());
        assert!(signing_in.is_signing_in());
        assert!(!signing_in.is_expired());
        assert!(signing_in.profile().is_none());

        let expired = AuthState::Expired;
        assert!(!expired.is_signed_in());
        assert!(!expired.is_signing_in());
        assert!(expired.is_expired());
        assert!(expired.profile().is_none());

        let signed_no_profile = AuthState::SignedIn(None);
        assert!(signed_no_profile.is_signed_in());
        assert!(!signed_no_profile.is_signing_in());
        assert!(!signed_no_profile.is_expired());
        assert!(signed_no_profile.profile().is_none());

        let profile = UserProfile {
            name: "Ada Lovelace".to_owned(),
            handle: Some("@ada".to_owned()),
            email: Some("ada@example.com".to_owned()),
            avatar_url: Some("https://example.com/avatar.jpg".to_owned()),
        };
        let signed = AuthState::SignedIn(Some(profile.clone()));
        assert!(signed.is_signed_in());
        assert!(!signed.is_signing_in());
        assert!(!signed.is_expired());
        assert_eq!(signed.profile(), Some(&profile));
    }
}
