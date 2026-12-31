use tr064::Fingerprint;

/// What can go wrong, sorted by what the user can do about it.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the router cannot be reached: {0}")]
    Unreachable(String),
    #[error("user name or password is wrong")]
    WrongCredentials,
    #[error("this needs a login")]
    LoginRequired,
    /// The login works, but lacks a right (606).
    #[error("the login is not allowed to do this")]
    NotPermitted,
    /// 866: has to be confirmed on the router or a phone.
    #[error("this has to be confirmed at the router")]
    SecondFactorRequired,
    /// 867: too many attempts, up to 60 minutes.
    #[error("confirmation is blocked, try again in an hour")]
    SecondFactorBlocked,
    /// 868: another confirmation is running, up to two minutes.
    #[error("another confirmation is running, try again in two minutes")]
    SecondFactorBusy,
    /// Either the router has a new certificate or someone else is answering.
    #[error("the router presents another certificate than before")]
    CertificateChanged {
        expected: Fingerprint,
        found: Fingerprint,
    },
    /// This model or firmware lacks the function.
    #[error("the router does not offer {0}")]
    Unsupported(String),
    /// Somebody else was faster.
    #[error("the entry has changed meanwhile")]
    Changed,
    #[error("the router reports error {code}")]
    Router { code: u16 },
    #[error("unexpected answer: {0}")]
    Answer(String),
    #[error("keyring: {0}")]
    Keyring(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl Error {
    pub(crate) fn from_code(code: u16) -> Self {
        match code {
            606 => Self::NotPermitted,
            866 => Self::SecondFactorRequired,
            867 => Self::SecondFactorBlocked,
            868 => Self::SecondFactorBusy,
            401 => Self::Unsupported("this action".into()),
            code => Self::Router { code },
        }
    }
}

impl From<tr064::Error> for Error {
    fn from(e: tr064::Error) -> Self {
        use tr064::Error as T;
        match e {
            T::AuthenticationFailed => Self::WrongCredentials,
            T::CredentialsRequired => Self::LoginRequired,
            T::CertificateMismatch { expected, found } => {
                Self::CertificateChanged { expected, found }
            }
            T::UnknownService(name) => Self::Unsupported(name),
            T::Upnp { code, .. } => Self::from_code(code),
            // The URL can hold a session id, so it stays out of the message.
            T::Http(e) => Self::Unreachable(e.without_url().to_string()),
            T::Status { status, .. } => Self::Answer(format!("HTTP status {status}")),
            other => Self::Answer(other.to_string()),
        }
    }
}

impl From<roxmltree::Error> for Error {
    fn from(e: roxmltree::Error) -> Self {
        Self::Answer(format!("invalid XML: {e}"))
    }
}
