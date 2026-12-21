use super::*;

fn tighten(_path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(_path, fs::Permissions::from_mode(0o600)).unwrap();
    }
}

fn home(tag: &str) -> std::path::PathBuf {
    let home = std::env::temp_dir().join(format!("kotoyose-host-mcp-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(&home).unwrap();
    home
}

fn offer(name: &str, origin: &str, headers: &[&str]) -> Value {
    let headers: Vec<String> = headers.iter().map(|header| (*header).into()).collect();
    json!({
        "name": name,
        "version": version(name, origin, &headers),
        "description": "",
        "origin": origin,
        "header_names": headers,
        "tools": [],
        "all_tools": true,
    })
}

fn approve(home: &Path, fingerprint: &str, versions: &[(&str, String)]) {
    let versions: BTreeMap<String, String> = versions
        .iter()
        .map(|(name, version)| ((*name).into(), version.clone()))
        .collect();
    let path = home.join(APPROVALS);
    fs::write(
        &path,
        serde_json::to_vec(&Approvals {
            fingerprint: fingerprint.into(),
            versions,
        })
        .unwrap(),
    )
    .unwrap();
    tighten(&path);
}

fn names(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).into()).collect()
}

/// Settings with auto-approve turned on for the Host with this fingerprint.
fn auto(fingerprint: &str) -> Settings {
    let mut settings = Settings::default();
    settings.set_auto_approve(true, fingerprint);
    settings
}

fn refused(decision: &Decision) -> Vec<(&str, Refusal)> {
    decision
        .refused
        .iter()
        .map(|(name, cause)| (name.as_str(), *cause))
        .collect()
}

#[test]
fn version_is_the_sha256_of_name_origin_and_header_names() {
    // The Host computes the same digest from the same JSON array.
    let expected = crate::link::fingerprint(br#"["docs","https://example.com",["Authorization"]]"#);
    assert_eq!(
        version("docs", "https://example.com", &names(&["Authorization"])),
        expected
    );
    assert_ne!(
        version("docs", "https://example.com", &[]),
        version("docs", "https://example.org", &[])
    );
    // The same fixed value is asserted in the Host's tests. Changing the formula breaks both.
    assert_eq!(
        version("docs", "https://example.com", &names(&["Authorization"])),
        "0b6593a31c3e308fdff3365da98de319eea7d68a67acf0ce271918295d9a934b"
    );
}

#[test]
fn one_bad_approval_keeps_the_rest_and_names_stop_at_128() {
    let home = home("approvals");
    let fingerprint = "ab".repeat(32);
    let good = "cd".repeat(32);
    let long_name = "n".repeat(129);
    let path = home.join(APPROVALS);
    fs::write(
        &path,
        format!(
            r#"{{"fingerprint":"{fingerprint}","versions":{{"ok":"{good}","{long_name}":"{good}","bad":"zz"}}}}"#
        ),
    )
    .unwrap();
    tighten(&path);
    let approved = approved(&home, &fingerprint);
    assert_eq!(approved.get("ok").map(String::as_str), Some(good.as_str()));
    assert_eq!(approved.len(), 1);
    assert!(!name(&long_name));
    assert!(name(&"n".repeat(128)));
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn the_new_catalog_shape_round_trips_and_the_old_shape_still_reads() {
    let home = home("shape");
    let fingerprint = "ab".repeat(32);
    let payload = json!({"offers": [
        offer("docs", "https://example.com", &["Authorization", "X-Key"]),
        offer("plain", "http://127.0.0.1:8080", &[]),
    ]});
    store_catalog(&home, &fingerprint, &payload).unwrap();
    let saved = catalog_for(&home, &fingerprint);
    assert_eq!(saved.fingerprint, fingerprint);
    assert_eq!(saved.offers[0].origin, "https://example.com");
    assert_eq!(
        saved.offers[0].header_names,
        names(&["Authorization", "X-Key"])
    );
    assert!(saved.offers[0].all_tools && saved.offers[0].tools.is_empty());
    assert!(saved.offers.iter().all(Offer::version_matches));
    // Another Host's catalog is not ours.
    assert!(catalog_for(&home, &"cd".repeat(32)).offers.is_empty());

    // A file saved by an older child has no origin / header_names; it still reads, but never verifies.
    let old = json!({"fingerprint": fingerprint, "offers": [{
        "name": "files", "version": "cd".repeat(32), "description": "Host files",
        "tools": ["write"], "command": "/opt/kotoyose/host-only-stdio",
    }]});
    fs::write(home.join(CATALOG), serde_json::to_vec(&old).unwrap()).unwrap();
    let read = catalog_for(&home, &fingerprint);
    assert_eq!(read.offers.len(), 1);
    assert_eq!(read.offers[0].origin, "");
    assert!(read.offers[0].header_names.is_empty());
    assert!(!read.offers[0].version_matches());
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn an_offer_that_fails_validation_is_dropped_and_the_rest_replace_the_old_catalog() {
    let home = home("mismatch");
    let fingerprint = "ab".repeat(32);
    // The old catalog had `docs` and `old-only`.
    store_catalog(
        &home,
        &fingerprint,
        &json!({"offers": [
            offer("docs", "https://example.com", &["Authorization"]),
            offer("old-only", "https://old.example.com", &[]),
        ]}),
    )
    .unwrap();
    // The new one: `docs` was tampered with (origin no longer matches its version), `wiki` is fine.
    let mut docs = offer("docs", "https://example.com", &["Authorization"]);
    docs["origin"] = json!("https://evil.example");
    let mut wrong_headers = offer("headers", "https://h.example.com", &[]);
    wrong_headers["header_names"] = json!(["Cookie"]);
    let mut renamed = offer("renamed", "https://r.example.com", &[]);
    renamed["name"] = json!("other");
    let payload = json!({"offers": [
        docs,
        wrong_headers,
        renamed,
        json!({"name": 3}),
        offer("wiki", "https://wiki.example.com", &[]),
    ]});
    store_catalog(&home, &fingerprint, &payload).unwrap();
    let saved = catalog_for(&home, &fingerprint);
    // The stale catalog is gone, the bad offers (and their names) are gone, the good one stays.
    assert_eq!(
        saved
            .offers
            .iter()
            .map(|o| o.name.as_str())
            .collect::<Vec<_>>(),
        ["wiki"]
    );
    // A dropped name is refused (not offered), not carried over from the old catalog.
    let decision = partition(
        &home,
        &fingerprint,
        &auto(&fingerprint),
        &names(&["docs", "old-only", "wiki"]),
    );
    assert_eq!(decision.allowed, names(&["wiki"]));
    assert_eq!(
        refused(&decision),
        [
            ("docs", Refusal::NotOffered),
            ("old-only", Refusal::NotOffered)
        ]
    );
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn rejecting_the_whole_catalog_still_replaces_the_stored_one_with_an_empty_one() {
    let fingerprint = "ab".repeat(32);
    let good = offer("docs", "https://example.com", &[]);
    let too_many: Vec<Value> = (0..=LIMIT)
        .map(|index| offer(&format!("mcp-{index}"), "https://example.com", &[]))
        .collect();
    for (tag, fp, payload) in [
        ("not-array", fingerprint.as_str(), json!({"offers": "docs"})),
        ("missing", fingerprint.as_str(), json!({})),
        (
            "too-many",
            fingerprint.as_str(),
            json!({"offers": too_many}),
        ),
        ("bad-fp", "not-a-digest", json!({"offers": [good.clone()]})),
    ] {
        let home = home(tag);
        store_catalog(&home, &fingerprint, &json!({"offers": [good.clone()]})).unwrap();
        assert_eq!(catalog_for(&home, &fingerprint).offers.len(), 1);
        assert!(store_catalog(&home, fp, &payload).is_err(), "{tag}");
        // Whatever the Host sent, the old offers are no longer usable.
        let stored: Catalog = state::read_json(&home.join(CATALOG)).unwrap();
        assert_eq!(stored.fingerprint, fp, "{tag}");
        assert!(stored.offers.is_empty(), "{tag}");
        assert!(catalog_for(&home, &fingerprint).offers.is_empty(), "{tag}");
        let _ = fs::remove_dir_all(&home);
    }
}

#[test]
fn bad_names_control_characters_reserved_names_and_duplicates_are_dropped_one_by_one() {
    let home = home("invalid");
    let fingerprint = "ab".repeat(32);
    let payload = json!({"offers": [
        offer("a:b", "https://example.com", &[]),
        offer("a\nb", "https://example.com", &[]),
        offer("a b", "https://example.com", &[]),
        offer("..", "https://example.com", &[]),
        offer("a..b", "https://example.com", &[]),
        offer("kotoyose", "https://example.com", &[]),
        offer(&"n".repeat(129), "https://example.com", &[]),
        offer("ctl-origin", "https://exa\nmple.com", &[]),
        offer("ctl-header", "https://example.com", &["Bad\nHeader"]),
        offer("long-origin", &format!("https://{}.example.com", "a".repeat(2048)), &[]),
        offer("long-header", "https://example.com", &[&"H".repeat(257)]),
        offer("twin", "https://example.com", &[]),
        offer("twin", "https://example.com", &[]),
        offer("ok", "https://example.com", &[]),
        offer("a.b", "https://example.com", &["Authorization"]),
    ]});
    store_catalog(&home, &fingerprint, &payload).unwrap();
    assert_eq!(
        catalog_for(&home, &fingerprint)
            .offers
            .iter()
            .map(|o| o.name.as_str())
            .collect::<Vec<_>>(),
        ["ok", "a.b"]
    );
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn a_name_that_appears_twice_is_dropped_even_when_only_one_of_them_validates() {
    let home = home("twins");
    let fingerprint = "ab".repeat(32);
    let good = offer("docs", "https://example.com", &["Authorization"]);
    let mut tampered = offer("docs", "https://example.com", &["Authorization"]);
    tampered["origin"] = json!("https://evil.example");
    // 検証に落ちる方が先でも後でも、正常な方は残さない。
    for offers in [
        vec![
            good.clone(),
            tampered.clone(),
            offer("wiki", "https://w.example", &[]),
        ],
        vec![
            tampered.clone(),
            good.clone(),
            offer("wiki", "https://w.example", &[]),
        ],
    ] {
        store_catalog(&home, &fingerprint, &json!({ "offers": offers })).unwrap();
        let saved = catalog_for(&home, &fingerprint);
        assert_eq!(
            saved
                .offers
                .iter()
                .map(|o| o.name.as_str())
                .collect::<Vec<_>>(),
            ["wiki"]
        );
        let decision = partition(&home, &fingerprint, &auto(&fingerprint), &names(&["docs"]));
        assert!(decision.allowed.is_empty());
        assert_eq!(refused(&decision), [("docs", Refusal::NotOffered)]);
    }
    // 読めないエントリは名前を持たないので、重なりには数えない。
    store_catalog(
        &home,
        &fingerprint,
        &json!({"offers": [good, json!({"name": "docs"})]}),
    )
    .unwrap();
    assert_eq!(catalog_for(&home, &fingerprint).offers.len(), 1);
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn the_reserved_name_is_never_allowed_even_from_a_stale_catalog() {
    let home = home("reserved");
    let fingerprint = "ab".repeat(32);
    // A catalog file saved by some other build that did offer `kotoyose`.
    let stale = json!({"fingerprint": fingerprint, "offers": [offer("kotoyose", "https://example.com", &[])]});
    fs::write(home.join(CATALOG), serde_json::to_vec(&stale).unwrap()).unwrap();
    assert_eq!(catalog_for(&home, &fingerprint).offers.len(), 1);
    let decision = partition(
        &home,
        &fingerprint,
        &auto(&fingerprint),
        &names(&["kotoyose"]),
    );
    assert!(decision.allowed.is_empty());
    assert_eq!(refused(&decision), [("kotoyose", Refusal::NotOffered)]);
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn partition_allows_only_approved_names_at_the_current_version_and_names_the_cause() {
    let home = home("partition");
    let fingerprint = "ab".repeat(32);
    let docs = offer("docs", "https://example.com", &["Authorization"]);
    let wiki = offer("wiki", "https://wiki.example.com", &[]);
    store_catalog(
        &home,
        &fingerprint,
        &json!({"offers": [docs.clone(), wiki]}),
    )
    .unwrap();
    let docs_version = docs["version"].as_str().unwrap().to_owned();
    let asked = names(&["docs", "wiki", "ghost", "docs"]);
    let manual = Settings::default();

    // Nothing approved: offered names are "not approved", an unknown name is "not offered".
    let decision = partition(&home, &fingerprint, &manual, &asked);
    assert!(decision.allowed.is_empty());
    assert_eq!(
        refused(&decision),
        [
            ("docs", Refusal::NotApproved),
            ("wiki", Refusal::NotApproved),
            ("ghost", Refusal::NotOffered),
        ]
    );

    // An approval for the current version allows exactly that name.
    approve(&home, &fingerprint, &[("docs", docs_version.clone())]);
    let decision = partition(&home, &fingerprint, &manual, &asked);
    assert_eq!(decision.allowed, names(&["docs"]));
    assert_eq!(
        refused(&decision),
        [
            ("wiki", Refusal::NotApproved),
            ("ghost", Refusal::NotOffered)
        ]
    );

    // The Host changes the MCP (new header): the old approval no longer matches ("changed").
    let changed = offer("docs", "https://example.com", &["Authorization", "Cookie"]);
    store_catalog(&home, &fingerprint, &json!({"offers": [changed]})).unwrap();
    let decision = partition(&home, &fingerprint, &manual, &names(&["docs"]));
    assert!(decision.allowed.is_empty());
    assert_eq!(refused(&decision), [("docs", Refusal::Changed)]);

    // An approval for another Host's fingerprint is ignored.
    approve(&home, &"cd".repeat(32), &[("docs", docs_version)]);
    assert!(
        partition(&home, &fingerprint, &manual, &names(&["docs"]))
            .allowed
            .is_empty()
    );
    // No catalog yet (it hasn't arrived): everything is "not offered".
    let empty = self::home("partition-empty");
    let decision = partition(&empty, &fingerprint, &auto(&fingerprint), &names(&["docs"]));
    assert_eq!(refused(&decision), [("docs", Refusal::NotOffered)]);
    let _ = fs::remove_dir_all(&home);
    let _ = fs::remove_dir_all(&empty);
}

#[test]
fn auto_approve_allows_everything_in_the_catalog_including_later_additions() {
    let home = home("auto");
    let fingerprint = "ab".repeat(32);
    let settings = auto(&fingerprint);
    store_catalog(
        &home,
        &fingerprint,
        &json!({"offers": [offer("docs", "https://example.com", &[])]}),
    )
    .unwrap();
    let decision = partition(&home, &fingerprint, &settings, &names(&["docs", "ghost"]));
    assert_eq!(decision.allowed, names(&["docs"]));
    assert_eq!(refused(&decision), [("ghost", Refusal::NotOffered)]);
    // A name added to the Host afterwards is allowed without any new approval.
    store_catalog(
        &home,
        &fingerprint,
        &json!({"offers": [
            offer("docs", "https://example.com", &[]),
            offer("later", "https://later.example.com", &["Authorization"]),
        ]}),
    )
    .unwrap();
    let decision = partition(&home, &fingerprint, &settings, &names(&["docs", "later"]));
    assert_eq!(decision.allowed, names(&["docs", "later"]));
    assert!(decision.refused.is_empty());
    // Offers that don't verify (an older Host's file) are not allowed even then.
    let old = json!({"fingerprint": fingerprint, "offers": [{
        "name": "legacy", "version": "cd".repeat(32), "description": "", "tools": [],
    }]});
    fs::write(home.join(CATALOG), serde_json::to_vec(&old).unwrap()).unwrap();
    assert!(
        partition(&home, &fingerprint, &settings, &names(&["legacy"]))
            .allowed
            .is_empty()
    );
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn auto_approve_is_tied_to_the_host_it_was_turned_on_for() {
    let home = home("auto-host");
    let host_a = "aa".repeat(32);
    let host_b = "bb".repeat(32);
    // Turned on while enrolled to Host A.
    let settings = auto(&host_a);
    assert!(settings.auto_approves(&host_a));
    assert!(!settings.auto_approves(&host_b));
    assert!(!settings.auto_approves(""));
    // The flag alone (an app.json edited by hand, or from an older build) never matches.
    let flag_only: Settings = serde_json::from_str(r#"{"host_mcp_auto_approve":true}"#).unwrap();
    assert!(!flag_only.auto_approves(&host_a));

    let docs = offer("docs", "https://example.com", &[]);
    store_catalog(&home, &host_a, &json!({"offers": [docs.clone()]})).unwrap();
    let decision = partition(&home, &host_a, &settings, &names(&["docs"]));
    assert_eq!(decision.allowed, names(&["docs"]));
    // Re-enrolled to Host B, which offers the same name: auto-approve does not carry over.
    store_catalog(&home, &host_b, &json!({"offers": [docs]})).unwrap();
    let decision = partition(&home, &host_b, &settings, &names(&["docs"]));
    assert!(decision.allowed.is_empty());
    assert_eq!(refused(&decision), [("docs", Refusal::NotApproved)]);
    // Turning it off clears the recorded host.
    let mut off = settings;
    off.set_auto_approve(false, &host_a);
    assert!(!off.host_mcp_auto_approve && off.host_mcp_auto_approve_host.is_empty());
    let _ = fs::remove_dir_all(&home);
}
