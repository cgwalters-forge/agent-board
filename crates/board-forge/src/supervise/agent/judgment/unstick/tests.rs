use super::*;
use crate::poll::MARKER;
use std::cell::RefCell;

const REPO: &str = "example/project";
const HEAD: &str = "abcdef0123456789abcdef0123456789abcdef01";
const PULL: &str = "/repos/example/project/pulls/4";
const STOP_AT: &str = "2026-10-16T10:00:00Z";
const LATER: &str = "2026-10-16T11:00:00Z";
const DISPATCH: &str = "/repos/example/control/actions/workflows/dispatch.yml/dispatches";
const RELEASE: &str = "/repos/example/project/pulls/4/requested_reviewers";

fn review_stop() -> String {
    format!(
        "{REVIEW_RUN_ENDED}https://github.com/{REPO}/actions/runs/77 ended (cancelled) with no review of abcdef0, too long ago to re-run; re-run or review it"
    )
}

fn fix_stop(round: u64, conclusion: &str) -> String {
    format!(
        "fix round {round}{ROUND_BLOCKED}https://github.com/example/control/actions/runs/66 ended ({conclusion}) and pushed no new head for abcdef0 (checks fail)"
    )
}

fn stop_comment(id: u64, rounds: u64, reason: &str) -> Value {
    let state = json!({"rounds": rounds, "sha": HEAD, "stopped": true});
    json!({"id": id, "user": {"login": "worker"}, "created_at": STOP_AT, "updated_at": STOP_AT,
        "body": format!("<!-- {MARKER}: {state} -->\n{STOPPED}{reason}. owner's review is requested.\n\nGenerated-by: x")})
}

struct Forge {
    pull: Value,
    comments: RefCell<Value>,
    events: Value,
    reviews: Value,
    fail_dispatch: bool,
    writes: RefCell<Vec<(String, Value)>>,
}

impl Forge {
    fn new(reason: &str) -> Self {
        Self {
            pull: json!({"state": "open", "draft": false, "number": 4, "user": {"login": "worker"},
                "head": {"sha": HEAD}, "base": {"repo": {"default_branch": "main", "private": false}},
                "labels": [{"name": "bug"}], "requested_reviewers": [{"login": "owner"}]}),
            comments: RefCell::new(json!([stop_comment(20, 1, reason)])),
            events: json!([{"event": "review_requested", "id": 3, "created_at": STOP_AT,
                "actor": {"login": "worker"}, "requested_reviewer": {"login": "owner"}}]),
            reviews: json!([]),
            fail_dispatch: false,
            writes: RefCell::new(vec![]),
        }
    }

    fn writes(&self) -> Vec<String> {
        self.writes
            .borrow()
            .iter()
            .map(|(w, _)| w.clone())
            .collect()
    }
}

/// A stop on a cancelled review run before any fix round, whose release
/// resets nothing.
fn reviewing() -> Forge {
    let forge = Forge::new(&review_stop());
    forge
        .comments
        .replace(json!([stop_comment(20, 0, &review_stop())]));
    forge
}

impl Api for Forge {
    fn get(&self, path: &str) -> Result<Value> {
        let page = |p: &str| format!("{p}?per_page=100&page=1");
        Ok(match path {
            PULL => self.pull.clone(),
            p if p == page(&format!("/repos/{REPO}/issues/4/comments")) => {
                self.comments.borrow().clone()
            }
            p if p == page(&format!("/repos/{REPO}/issues/4/events")) => self.events.clone(),
            p if p == page(&format!("{PULL}/reviews")) => self.reviews.clone(),
            _ => bail!("Unexpected GET {path}"),
        })
    }

    fn graphql(&self, _: &str, _: Value) -> Result<Value> {
        bail!("No GraphQL")
    }

    fn send(&self, method: &str, path: &str, body: &Value) -> Result<Value> {
        self.writes
            .borrow_mut()
            .push((format!("{method} {path}"), body.clone()));
        match (method, path) {
            ("POST", DISPATCH) if self.fail_dispatch => bail!("GitHub HTTP status 500"),
            ("POST", DISPATCH) => Ok(json!({"workflow_run_id": 99})),
            ("POST", "/repos/example/project/issues/4/comments") => {
                let mut comment = json!({"id": 50, "user": {"login": "worker"},
                    "created_at": LATER, "updated_at": LATER});
                comment["body"] = body["body"].clone();
                self.comments
                    .borrow_mut()
                    .as_array_mut()
                    .unwrap()
                    .push(comment);
                Ok(json!({"id": 50}))
            }
            ("PATCH", "/repos/example/project/issues/comments/50") => {
                let comment = &mut self.comments.borrow_mut()[1];
                comment["body"] = body["body"].clone();
                comment["updated_at"] = json!("2026-10-16T11:01:00Z");
                Ok(json!({}))
            }
            _ => Ok(json!({})),
        }
    }

    fn download(&self, _: &str, _: u64) -> Result<Vec<u8>> {
        bail!("No downloads")
    }
}

/// The caps on, with a pass configuration whose `pr` is `pr`.
fn settings(pr: Value) -> Settings {
    // Tests run at once: each file its own.
    static FILES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = FILES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("unstick-pass-{}-{n}.json", std::process::id()));
    std::fs::write(
        &path,
        json!({"operator": "owner", "bot": "worker", "dispatchRepo": "example/control",
            "dispatchWorkflow": "dispatch.yml", "follow": ["example/control", REPO], "pr": pr})
        .to_string(),
    )
    .unwrap();
    let mut cfg = crate::supervise::tests::supervisor();
    cfg["agent"]["dailyCaps"] = json!({"review": 2, "retry_fix": 2, "comment": 1});
    cfg["agent"]["passConfig"] = json!(path.to_str().unwrap());
    Settings::from_json(&crate::supervise::tests::board(), &cfg, None).unwrap()
}

fn pass() -> Value {
    json!({"fixRounds": 3, "reviewWorkflow": "review.yml", "reviewPools": ["small"], "fixPools": ["small"]})
}

fn policy(s: &Settings) -> Policy<'_> {
    Policy::new(s, &json!({"small": {}, "large": {}}))
        .unwrap()
        .unwrap()
}

fn request(action: &str) -> Value {
    json!({"type": "supervisor_action", "action": action, "repository": REPO, "item": 4,
        "pool": "small"})
}

fn write(p: &Policy, action: &str) -> Write {
    match parse_batch(&request(action).to_string(), p).unwrap().pop() {
        Some(Checked::Write(w)) => w,
        _ => panic!("expected {action}"),
    }
}

fn run() -> Run {
    Run {
        profile_commit: None,
        source: Source::Comment(String::new()),
        run_url: "https://github.com/example/control/actions/runs/1".into(),
        default_branch: "main".into(),
        attempt: 1,
        now: millis(&json!(LATER)).unwrap(),
    }
}

#[test]
fn stop_actions_are_opt_in_typed_and_one_per_pull_request() {
    let s = settings(pass());
    let p = policy(&s);
    let lines = |rs: &[Value]| {
        rs.iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    };
    for action in ACTIONS {
        assert!(
            parse_batch(&lines(&[request(action)]), &p).is_ok(),
            "{action}"
        );
        let mut off = crate::supervise::tests::supervisor();
        off["agent"]["passConfig"] = json!("pass.json");
        let off = Settings::from_json(&crate::supervise::tests::board(), &off, None).unwrap();
        assert!(
            parse_batch(&lines(&[request(action)]), &policy(&off)).is_err(),
            "{action} off"
        );
        for (field, value) in [
            ("repository", json!("outside/project")),
            ("item", json!(0)),
            ("body", json!("Do something else")),
        ] {
            let mut r = request(action);
            r[field] = value;
            assert!(parse_batch(&lines(&[r]), &p).is_err(), "{action} {field}");
        }
    }
    for action in ACTIONS {
        let mut r = request(action);
        r["pool"] = json!("unknown");
        assert!(parse_batch(&lines(&[r]), &p).is_err(), "{action} pool");
        let mut r = request(action);
        r.as_object_mut().unwrap().remove("pool");
        assert!(parse_batch(&lines(&[r]), &p).is_err(), "{action} no pool");
        let comment = json!({"type": "supervisor_action", "action": "comment",
            "repository": REPO, "item": 4, "body": "Briefing the run."});
        assert!(
            parse_batch(&lines(&[comment, request(action)]), &p).is_err(),
            "{action} comment"
        );
    }
    assert!(
        parse_batch(&lines(&[request("review"), request("retry_fix")]), &p).is_err(),
        "two on one pull request"
    );
    // The pass starts fresh counts on a released stop, so none is released bare.
    assert!(parse_batch(&lines(&[request("release_stop")]), &p).is_err());
}

#[test]
fn each_action_needs_the_pass_s_current_stop_and_its_review_request() {
    let s = settings(pass());
    let p = policy(&s);
    type Change = fn(&mut Forge);
    let cases: &[(&str, &str, Change)] = &[
        ("closed", "retry_fix", |f| f.pull["state"] = json!("closed")),
        ("draft", "retry_fix", |f| f.pull["draft"] = json!(true)),
        ("another author's", "retry_fix", |f| {
            f.pull["user"]["login"] = json!("someone")
        }),
        ("pushed since", "retry_fix", |f| {
            f.pull["head"]["sha"] = json!("0".repeat(40))
        }),
        ("no review request", "retry_fix", |f| {
            f.pull["requested_reviewers"] = json!([])
        }),
        ("edited stop", "retry_fix", |f| {
            f.comments.borrow_mut()[0]["updated_at"] = json!(LATER)
        }),
        ("a round since", "retry_fix", |f| {
            let state = json!({"rounds": 2, "sha": HEAD});
            f.comments.borrow_mut().as_array_mut().unwrap().push(json!({
                "id": 21, "user": {"login": "worker"}, "created_at": LATER, "updated_at": LATER,
                "body": format!("<!-- {MARKER}: {state} -->\nFix round 2.")}));
        }),
        ("a person's marker", "retry_fix", |f| {
            f.comments.borrow_mut()[0]["user"]["login"] = json!("someone")
        }),
        ("the operator's request", "retry_fix", |f| {
            f.events[0]["actor"]["login"] = json!("owner")
        }),
        ("requested after the stop", "retry_fix", |f| {
            f.events[0]["created_at"] = json!(LATER)
        }),
        ("no request event", "retry_fix", |f| f.events = json!([])),
        ("operator commented", "retry_fix", |f| {
            f.comments.borrow_mut().as_array_mut().unwrap().push(json!({
                "id": 22, "user": {"login": "owner"}, "created_at": LATER, "body": "Wait."}));
        }),
        (
            "operator reviewed",
            "retry_fix",
            |f| f.reviews = json!([{"user": {"login": "owner"}, "submitted_at": LATER}]),
        ),
        (
            "operator commented in the stop's second",
            "retry_fix",
            |f| {
                f.comments.borrow_mut().as_array_mut().unwrap().push(json!({
                "id": 22, "user": {"login": "owner"}, "created_at": STOP_AT, "body": "Wait."}));
            },
        ),
        ("operator reviewed in the stop's second", "retry_fix", |f| {
            f.reviews = json!([{"user": {"login": "owner"}, "submitted_at": STOP_AT}])
        }),
        ("held", "retry_fix", |f| {
            f.pull["labels"] = json!([{"name": "bug"}, {"name": "Hold"}])
        }),
        ("held by the supervisor", "retry_fix", |f| {
            f.pull["labels"] = json!([{"name": crate::stop::SUPERVISOR_LABEL}])
        }),
        ("held for review", "review", |f| {
            f.comments
                .replace(json!([stop_comment(20, 0, &review_stop())]));
            f.pull["labels"] = json!([{"name": "hold"}]);
        }),
        ("no labels read", "retry_fix", |f| {
            f.pull.as_object_mut().unwrap().remove("labels");
        }),
        ("a private repository", "review", |f| {
            f.comments
                .replace(json!([stop_comment(20, 0, &review_stop())]));
            f.pull["base"]["repo"]["private"] = json!(true);
        }),
        ("unknown visibility", "retry_fix", |f| {
            f.pull["base"]["repo"]
                .as_object_mut()
                .unwrap()
                .remove("private");
        }),
        ("supervisor note", "retry_fix", |f| {
            f.comments.borrow_mut().as_array_mut().unwrap().push(json!({
                "id": 19, "user": {"login": "worker"}, "created_at": "2026-10-16T09:00:00Z",
                "body": format!("Look here.\n\n{}", crate::input::SUPERVISOR_NOTE)}));
        }),
        ("fix action on a review stop", "retry_fix", |f| {
            f.comments
                .replace(json!([stop_comment(20, 1, &review_stop())]));
        }),
        ("review action on a fix stop", "review", |_| ()),
        ("a run that succeeded", "retry_fix", |f| {
            f.comments
                .replace(json!([stop_comment(20, 1, &fix_stop(1, "success"))]));
        }),
        ("another round's stop", "retry_fix", |f| {
            f.comments
                .replace(json!([stop_comment(20, 2, &fix_stop(1, "failure"))]));
        }),
        ("rounds spent", "retry_fix", |f| {
            f.comments
                .replace(json!([stop_comment(20, 3, &fix_stop(3, "failure"))]));
        }),
        ("a missing-data stop", "retry_fix", |f| {
            let state = json!({"rounds": 1, "sha": HEAD, "stopped": true, "missing_data_run": 66});
            f.comments.borrow_mut()[0]["body"] = json!(format!(
                "<!-- {MARKER}: {state} -->\n{STOPPED}recorded run handed back missing data."
            ));
        }),
        ("a supervisor stop", "retry_fix", |f| {
            let state = json!({"rounds": 1, "sha": HEAD, "stopped": true});
            f.comments.borrow_mut()[0]["body"] = json!(format!(
                "<!-- {MARKER}: {state} -->\n{}[empty-fix] no change; tracking pending.",
                crate::stop::SUPERVISOR_PREFIX
            ));
        }),
        ("a review run that timed out", "review", |f| {
            let reason = review_stop().replace("(cancelled)", "(timed_out)");
            f.comments.replace(json!([stop_comment(20, 0, &reason)]));
        }),
        // Its release would give the spent round back.
        ("a review after a fix round", "review", |f| {
            f.comments
                .replace(json!([stop_comment(20, 1, &review_stop())]));
        }),
        ("a review after a checks rerun", "review", |f| {
            let state = json!({"rounds": 0, "sha": HEAD, "stopped": true, "checks_rerun": HEAD});
            f.comments.replace(json!([stop_comment(20, 0, "")]));
            f.comments.borrow_mut()[0]["body"] = json!(format!(
                "<!-- {MARKER}: {state} -->\n{STOPPED}{}.",
                review_stop()
            ));
        }),
        ("a review beside the agent's text", "review", |f| {
            f.comments
                .replace(json!([stop_comment(20, 0, &review_stop()), {
                "id": 19, "user": {"login": "worker"}, "created_at": "2026-10-16T09:00:00Z",
                "body": format!("Look here.\n\n{}", crate::input::SUPERVISOR_NOTE)}]));
        }),
        ("a fix run outside the dispatcher", "retry_fix", |f| {
            let reason = fix_stop(1, "failure").replace("example/control", "example/project");
            f.comments.replace(json!([stop_comment(20, 1, &reason)]));
        }),
    ];
    for (name, action, change) in cases {
        let mut forge = Forge::new(&fix_stop(1, "failure"));
        // Each case's action passes on the unchanged stop.
        if *action == "review" {
            assert!(ready(&reviewing(), &p, &write(&p, action)).is_ok());
        } else {
            assert!(ready(&forge, &p, &write(&p, action)).is_ok(), "{name}");
        }
        change(&mut forge);
        assert!(ready(&forge, &p, &write(&p, action)).is_err(), "{name}");
        assert!(
            apply(&forge, &p, &run(), &write(&p, action)).is_err(),
            "{name}"
        );
        assert!(forge.writes().is_empty(), "{name}");
    }
    // The runs go only to the pass's own pools for them.
    let mut narrow = pass();
    narrow["reviewPools"] = json!(["large"]);
    narrow["fixPools"] = json!(["large"]);
    let s = settings(narrow);
    let p = policy(&s);
    assert!(ready(&reviewing(), &p, &write(&p, "review")).is_err());
    assert!(
        ready(
            &Forge::new(&fix_stop(1, "failure")),
            &p,
            &write(&p, "retry_fix")
        )
        .is_err()
    );
}

#[test]
fn review_starts_the_pass_s_review_run_then_releases() {
    let routed = || {
        let mut pr = pass();
        pr["reviewDispatchRepositories"] = json!([REPO]);
        pr
    };
    for (pr, workflow, inputs) in [
        (
            pass(),
            "review.yml",
            json!({"pr": "4", "head": HEAD, "pool": "small"}),
        ),
        (
            routed(),
            "dispatch.yml",
            json!({"kind": "review", "repo": REPO, "item": "4", "head": HEAD, "pool": "small",
                "task": REVIEW_TASK}),
        ),
    ] {
        let s = settings(pr);
        let p = policy(&s);
        let forge = reviewing();
        apply(&forge, &p, &run(), &write(&p, "review")).unwrap();
        assert_eq!(
            *forge.writes.borrow(),
            [
                (
                    format!("POST /repos/{REPO}/actions/workflows/{workflow}/dispatches"),
                    json!({"ref": "main", "inputs": inputs})
                ),
                (format!("DELETE {RELEASE}"), json!({"reviewers": ["owner"]})),
            ]
        );
    }
}

#[test]
fn retry_fix_records_the_next_round_before_its_run_and_keeps_the_count() {
    let s = settings(pass());
    let p = policy(&s);
    let forge = Forge::new(&fix_stop(1, "failure"));
    apply(&forge, &p, &run(), &write(&p, "retry_fix")).unwrap();
    assert_eq!(
        forge.writes(),
        [
            "POST /repos/example/project/issues/4/comments".to_owned(),
            format!("POST {DISPATCH}"),
            "PATCH /repos/example/project/issues/comments/50".to_owned(),
            format!("DELETE {RELEASE}"),
        ]
    );
    let start = &forge.writes.borrow()[1].1;
    assert_eq!(start["inputs"]["kind"], "fix");
    assert_eq!(start["inputs"]["repo"], REPO);
    assert_eq!(start["inputs"]["item"], "4");
    assert_eq!(start["inputs"]["pool"], "small");
    // The pass reads the round as its own: counted, on this head, its run named.
    let marker = find_marker(forge.comments.borrow().as_array().unwrap(), "worker");
    assert_eq!(
        (
            marker.rounds,
            marker.sha.as_deref(),
            marker.run,
            marker.stopped
        ),
        (2, Some(HEAD), Some(99), false)
    );
    assert_eq!(marker.pool.as_deref(), Some("small"));
    // No stop is left to retry from.
    assert!(ready(&forge, &p, &write(&p, "retry_fix")).is_err());

    // A failed start leaves the hold in place, behind a stop that gives the
    // round back and that no action takes again.
    let forge = Forge {
        fail_dispatch: true,
        ..Forge::new(&fix_stop(1, "failure"))
    };
    assert!(apply(&forge, &p, &run(), &write(&p, "retry_fix")).is_err());
    assert!(!forge.writes().iter().any(|w| w.starts_with("DELETE ")));
    let marker = find_marker(forge.comments.borrow().as_array().unwrap(), "worker");
    assert_eq!(
        (marker.id, marker.rounds, marker.stopped),
        (Some(50), 1, true)
    );
    assert!(ready(&forge, &p, &write(&p, "retry_fix")).is_err());
}
