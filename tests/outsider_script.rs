//! The outsider check acts as a stranger: no token, so it must never depend on the GitHub REST API, whose anonymous
//! limit is shared and answered 403 on 2026-12-13 (run 49140669419).

#[test]
fn outsider_script_does_not_call_the_rate_limited_api() {
    let script = std::fs::read_to_string(".github/outsider.sh").unwrap();
    let code: String = script
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !code.contains("api.github.com"),
        "outsider.sh calls the REST API, which rate limits anonymous callers"
    );
    assert!(
        !code.contains("GH_TOKEN"),
        "outsider.sh must not need or use a token: a stranger has none"
    );
    assert!(
        code.contains("/releases/latest"),
        "outsider.sh must read the latest tag from the release page redirect"
    );
}
