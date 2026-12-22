use geodukt_server::auth::{AuthConfig, SECRET_ENV};

#[test]
fn a_blank_or_short_secret_is_an_error_naming_the_variable() {
    let from_env_with = |secret: &str| {
        // PLATFORM_JWT_SECRET is process-wide and this binary has one test
        unsafe { std::env::set_var(SECRET_ENV, secret) };
        AuthConfig::from_env()
    };

    for blank in ["", " ".repeat(32).as_str()] {
        assert_eq!(
            from_env_with(blank).unwrap_err().to_string(),
            "PLATFORM_JWT_SECRET is empty or only whitespace"
        );
    }
    assert_eq!(
        from_env_with(&"s".repeat(31)).unwrap_err().to_string(),
        "PLATFORM_JWT_SECRET is 31 bytes, need at least 32"
    );
    assert!(from_env_with(&"s".repeat(32)).unwrap().enabled());
}
