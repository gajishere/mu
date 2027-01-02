use super::*;
use crate::model::{AgentNode, Session};

fn kind_of(text: &str, asked: bool, recent: &[&str]) -> Kind {
    let recent: Vec<String> = recent.iter().map(|s| s.to_string()).collect();
    classify(&Message { text, recent: &recent, asked, project: true, ..Default::default() })
}

fn kind(text: &str) -> Kind {
    kind_of(text, false, &[])
}

#[test]
fn messages_get_their_kind() {
    for text in [
        "how is it going",
        "How's it going?",
        "what are the workers doing",
        "what are you doing now?",
        "status",
        "status?",
        "any update",
        "is it done?",
        "done yet?",
        "sudah sampai mana",
        "udah sampai mana bro?",
        "gimana progresnya",
        "workers lagi apa?",
        "lagi ngapain",
        "how much limit is left?",
        "sisa limit berapa",
    ] {
        assert_eq!(kind(text), Kind::Status, "{text}");
    }
    for text in ["what is a mutex?", "apa bedanya TCP dan UDP?", "translate 'selamat pagi' into English", "what model are you running the tests with?", "how much?", "see?"] {
        assert_eq!(kind(text), Kind::Quick, "{text}");
    }
    for text in [
        "is it safe to delete the database?",
        "why is the build failing?",
        "why does our login fail?",
        "is it safe to drop the table?",
        "add a status column to the users table",
        "fix the status badge",
        "show the progress bar on the download page",
        "what does this function do?",
        "is the build done with errors in src/main.rs?",
        "delete all the logs",
        "yes do it",
        "continue",
        "lanjut",
        "ok go ahead",
        "do that",
        "/review",
        "make it better",
    ] {
        assert_eq!(kind(text), Kind::Work, "{text}");
    }
}

#[test]
fn follow_ups_and_attachments_are_work() {
    assert_eq!(kind_of("ok", false, &[]), Kind::Talk);
    assert_eq!(kind_of("ok", true, &[]), Kind::Work);
    assert_eq!(kind_of("the second one", true, &[]), Kind::Work);
    assert_eq!(kind_of("what does that mean?", false, &["why does the deploy crash?"]), Kind::Work);
    let m = Message { text: "what is this?", attached: true, ..Default::default() };
    assert_eq!(classify(&m), Kind::Work);
}

#[test]
fn status_never_goes_to_a_run_and_local_only_keeps_a_small_question_here() {
    for research in [false, true] {
        for (local, allowed) in [(true, true), (false, false), (false, true)] {
            assert_eq!(take(Kind::Status, research, local, allowed), Take::Status);
            assert_eq!(take(Kind::Work, research, local, allowed), Take::Send);
        }
    }
    for kind in [Kind::Talk, Kind::Who] {
        // Small talk needs no model at all.
        assert_eq!(take(kind, false, false, false), Take::Own);
        assert_eq!(take(kind, true, true, true), Take::Send);
    }
    assert_eq!(take(Kind::Quick, false, true, true), Take::Quick);
    assert_eq!(take(Kind::Quick, false, false, true), Take::Send);
    assert_eq!(take(Kind::Quick, false, false, false), Take::Refuse);
    assert_eq!(take(Kind::Quick, true, true, true), Take::Send);
}

fn running_facts() -> Facts {
    Facts {
        running: Some(192),
        lead: "Claude Sonnet 5.6".into(),
        step: "Edit src/app.rs".into(),
        workers: vec![
            WorkerFact { role: "Coder 1".into(), task: "fix the tests".into(), state: "running", step: "Bash cargo test".into(), secs: 40 },
            WorkerFact { role: "Coder 2".into(), task: "write docs".into(), state: "done", ..Default::default() },
        ],
        checklist: vec![("Read the code".into(), ChecklistStatus::Done), ("Fix the bug".into(), ChecklistStatus::InProgress)],
        queued: 1,
        last: Some(("Coder 2: write docs".into(), true)),
        ..Default::default()
    }
}

#[test]
fn status_text_says_only_what_mu_knows() {
    let text = status_text(&running_facts(), false);
    assert_eq!(
        text,
        "Running for 3 min 12 s (Claude Sonnet 5.6). Latest step: Edit src/app.rs.\n\
- Coder 1 (running, 40 s): fix the tests | latest: Bash cargo test\n\
Checklist: 1 of 2 done. Now: Fix the bug.\n\
Last finished: Coder 2: write docs\n\
Messages waiting in the queue: 1."
    );
    assert!(!text.contains('%'));
    assert_eq!(status_text(&Facts::default(), false), "Nothing is running right now.");
    assert_eq!(status_text(&Facts::default(), true), "Tidak ada yang sedang berjalan.");
    assert!(indonesian("sudah sampai mana") && !indonesian("how is it going"));
    assert!(status_text(&running_facts(), true).starts_with("Sudah berjalan 3 min 12 s"));
}

#[test]
fn the_hand_over_word_is_never_shown() {
    for part in ["", "H", "HAND", "HANDOVER", "handover.", "**HAND"] {
        assert!(may_be_handover(part), "{part}");
    }
    for part in ["Hello", "Handing", "A mutex"] {
        assert!(!may_be_handover(part), "{part}");
    }
    assert!(hands_over("HANDOVER") && hands_over("handover.") && hands_over("I can't tell. HANDOVER"));
    assert!(!hands_over("A handover is when one shift passes work to the next."));
}

#[test]
fn the_prompt_is_short_and_names_the_model() {
    let prompt = system_prompt("Qwen3.5 4B");
    // About four characters a token.
    assert!(prompt.len() < 600 * 3, "{}", prompt.len());
    assert!(prompt.contains("mu Agent") && prompt.contains("Qwen3.5 4B") && prompt.contains(HANDOVER));
    let history = vec![("assistant", "old".to_string()), ("user", "a".to_string()), ("user", "b".to_string()), ("assistant", "c".to_string())];
    let messages = chat_messages("Qwen", &history, "d");
    let roles: Vec<&str> = messages.as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(roles, ["system", "user", "assistant", "user"]);
    assert_eq!(messages[1]["content"], "a\n\nb");
    // Asked beside a run, whose own message has no answer yet.
    let during = chat_messages("Qwen", &[("user", "run the tests".to_string())], "what is a mutex?");
    assert_eq!((during[1]["content"].as_str(), during[3]["content"].as_str()), (Some("run the tests"), Some("what is a mutex?")));
}

#[test]
fn the_lookup_prompt_is_short_and_carries_the_date() {
    let prompt = lookup_prompt("Qwen3.5 4B");
    assert!(prompt.len() < 600 * 3, "{}", prompt.len());
    let today = chrono::Local::now().format("%-d %B %Y").to_string();
    assert!(prompt.contains("Qwen3.5 4B") && prompt.contains(HANDOVER) && prompt.contains(&today));
    let messages = lookup_messages("Qwen", "who leads France?", "Title: X\nURL: https://a.example");
    let roles: Vec<&str> = messages.as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(roles, ["system", "user"]);
    let user = messages[1]["content"].as_str().unwrap();
    assert!(user.contains("https://a.example") && user.ends_with("who leads France?"));
}

#[test]
fn nothing_of_the_hand_over_word_may_be_shown() {
    for (text, shown) in [("Paris.", "Paris."), ("I can't tell. HANDOVER", "I can't tell. "), ("so HAND", "so "), ("NASH", "NAS"), ("HANDOVERx", "")] {
        assert_eq!(&text[..showable(text)], shown, "{text}");
    }
}

/// What mu does with a message when the search is allowed: look it up before any model is asked,
/// ask the local model and look it up if it isn't sure, or neither.
fn lookup(text: &str) -> (Kind, bool, bool) {
    let m = Message { text, project: true, ..Default::default() };
    let kind = classify(&m);
    (kind, looks_up_at_once(&m, kind), kind == Kind::Quick && public_fact(&m))
}

#[test]
fn a_public_fact_is_looked_up_and_nothing_of_the_users_is() {
    let at_once = [
        "what is the newest stable Rust version",
        "What is the latest version of Python?",
        "who is the president of France right now?",
        "what is the current population of Japan",
        "what is the price of gold today?",
        "when was the latest iPhone released?",
        "how much is one bitcoin in dollars now?",
        "siapa presiden Prancis sekarang",
        "berapa harga emas hari ini?",
        "apa versi terbaru Android?",
        "kapan iPhone terbaru dirilis?",
        "siapa juara Liga Champions terbaru?",
        "presiden Amerika sekarang siapa?",
    ];
    let missed: Vec<_> = at_once.iter().filter(|text| !lookup(text).1).map(|text| (text, lookup(text))).collect();
    assert!(missed.is_empty(), "{missed:#?}");
    // Small questions the local model answers itself, unless it says it isn't sure.
    for text in ["what is the capital of Australia?", "who was the first person on the moon?", "siapa penemu telepon?", "berapa tinggi Gunung Semeru?", "what does HTTP 404 mean?"] {
        assert_eq!(lookup(text), (Kind::Quick, false, true), "{text}");
    }
    let never = [
        "is my build using the newest Rust",
        "compare Rust and Go in 2027",
        "what is the latest version of my app?",
        "what is the newest version of Rust and how do I upgrade?",
        "what is the best laptop right now?",
        "should I upgrade to the latest Node?",
        "what is the difference between the latest Rust and C++?",
        "which is better, React or Vue today?",
        "research the latest news about GPUI",
        "search the web for the latest news",
        "what is the latest commit on this branch?",
        "what is the latest version of it?",
        "who is the author of that?",
        "what is in src/main.rs?",
        "what is on https://example.com today?",
        "what time is it now?",
        "how much of my limit is left today?",
        "what model are you now?",
        "versi Rust terbaru di laptopku berapa?",
        "apa bedanya Rust terbaru dan Go sekarang?",
        "bandingkan harga iPhone dan Samsung sekarang",
        "harganya sekarang berapa?",
        "sebaiknya saya beli emas hari ini?",
        "siapa presiden Prancis sekarang dan siapa perdana menterinya?",
        "riset berita terbaru tentang AI",
        "apa yang berubah di proyek ini hari ini?",
        "port berapa yang dipakai server dev sekarang?",
        "tolong update ke Rust terbaru",
        "update the readme to the latest version",
        "what is a mutex? And who invented it?",
        "what is the latest version?",
        "apa versi terbaru?",
    ];
    for text in never {
        let (kind, now, unsure) = lookup(text);
        assert!(!now && !unsure, "{text}: {kind:?}");
    }
    // A file, a picture or a quoted reply, and a short reply to a question of the lead's.
    for m in [
        Message { text: "what is the newest stable Rust version", attached: true, ..Default::default() },
        Message { text: "what is the newest Rust", asked: true, ..Default::default() },
        Message { text: "siapa presiden Prancis sekarang", asked: true, ..Default::default() },
    ] {
        assert!(!public_fact(&m) && !looks_up_at_once(&m, classify(&m)), "{m:?}");
    }
}

#[test]
fn old_sessions_and_settings_load_unchanged() {
    let new = Session::new_blank("d".into(), "b".into(), AgentNode::default_chain(), 1);
    let mut old = serde_json::to_value(&new).unwrap();
    old.as_object_mut().unwrap().remove("mu_agent");
    old.as_object_mut().unwrap().remove("mu_agent_lead");
    let loaded: Session = serde_json::from_value(old).unwrap();
    assert!(!loaded.mu_agent && loaded.mu_agent_lead.is_none());

    let turn = r#"{"AgentTurn":{"id":"a","role":"Lead","kind":"Lead","model":MODEL,"effort":"Medium","ultracode":false,"worker_badge":null,"body":"x","duration_label":"1s","tools":[],"streaming":false}}"#
        .replace("MODEL", &serde_json::to_string(&crate::model::ModelSpec::opus()).unwrap())
        .replace("\"Lead\",\"kind\":\"Lead\"", &format!("\"Lead\",\"kind\":{}", serde_json::to_string(&crate::model::AgentRoleKind::Lead).unwrap()))
        .replace("\"Medium\"", &serde_json::to_string(&crate::model::EffortLevel::Medium).unwrap());
    let entry: FlightEntry = serde_json::from_str(&turn).unwrap();
    assert!(matches!(&entry, FlightEntry::AgentTurn { answered: None, .. }));
    assert!(!serde_json::to_string(&entry).unwrap().contains("answered"));

    let settings: crate::config::OrchestrationSettings = toml::from_str("global_max_workers = 3").unwrap();
    assert_eq!(settings.mewstro, MewstroMode::Note);
}

// --- Mewstro in the three ways it matters ---------------------------------------------------------

fn decide(message: &str, mode: crate::local_ai::AiMode, pin: Option<&str>) -> mewstro::Decision {
    let pin = pin.map(|id| router::Pin { model: id.into(), tier: None, cloud: true });
    let route = route_of(&Message { text: message, project: true, ..Default::default() }, pin);
    let account = || mewstro::Account { signed_in: true, plan: Some("max".into()), ..Default::default() };
    mewstro::decide(&mewstro::Request {
        message,
        route: &route,
        mode,
        private_folder: false,
        accounts: mewstro::Accounts { claude: account(), chatgpt: account(), gemini: account() },
        locals: &[],
        unavailable: &[],
        consultation: mewstro::Consultation::NotAsked,
        before: None,
    })
}

#[test]
fn a_pin_wins_and_local_only_keeps_clouds_out() {
    use crate::local_ai::AiMode;
    let message = "refactor the storage module across the whole project";
    let chosen = decide(message, AiMode::Cloud, None);
    assert!(matches!(&chosen.outcome, mewstro::Outcome::Run(c) if c.source != mewstro::Source::Pin), "{chosen:?}");
    let pinned = decide(message, AiMode::Cloud, Some("claude-haiku-5-5"));
    assert!(matches!(&pinned.outcome, mewstro::Outcome::Run(c) if c.source == mewstro::Source::Pin && c.model == "claude-haiku-5-5"));
    let local = decide(message, AiMode::LocalOnly, None);
    assert!(matches!(local.outcome, mewstro::Outcome::Ask), "{local:?}");
    assert!(matches!(decide(message, AiMode::LocalOnly, Some("claude-haiku-5-5")).outcome, mewstro::Outcome::Ask));
}

/// Written and labelled before the rules were run on them.
#[test]
fn sixty_new_messages_are_never_wrongly_kept_here() {
    use Kind::{Quick as Q, Status as S, Work as W};
    let messages = [
        (W, "is it safe to force push now?"),
        (W, "should I merge this before lunch?"),
        (W, "should I upgrade to Node 24?"),
        (W, "is it safe to run the migration twice?"),
        (W, "do you think this function is too slow?"),
        (W, "which file handles the settings page?"),
        (W, "why does the login screen flicker?"),
        (W, "how many tests do I have?"),
        (W, "can you tell me what changed since yesterday?"),
        (W, "is it safe to share this .env file?"),
        (W, "should we cache the results?"),
        (W, "what did you change in the header?"),
        (W, "is this ready to ship?"),
        (W, "summarize the readme for me"),
        (W, "what port does the dev server use?"),
        (W, "can I delete the dist folder?"),
        (S, "how far have you gotten?"),
        (S, "anything new?"),
        (S, "are the workers finished?"),
        (S, "still going?"),
        (S, "where are you at?"),
        (S, "what's the progress so far?"),
        (Q, "what is a closure in javascript?"),
        (Q, "how do you say 'see you tomorrow' in French?"),
        (Q, "good morning mu"),
        (Q, "what does HTTP 404 mean?"),
        (Q, "what's the difference between a process and a thread?"),
        (Q, "give me a synonym for happy"),
        (W, "should I learn rust or go first?"),
        (W, "is it safe to eat raw cookie dough?"),
        (W, "aman nggak kalau aku force push sekarang?"),
        (W, "sebaiknya aku merge sekarang atau nanti?"),
        (W, "apakah aman menghapus folder node_modules?"),
        (W, "perlu nggak aku upgrade Node?"),
        (W, "kenapa halaman login-nya kedip-kedip?"),
        (W, "file mana yang ngatur halaman pengaturan?"),
        (W, "ada berapa test di proyekku?"),
        (W, "apa yang berubah sejak kemarin?"),
        (W, "boleh nggak folder dist dihapus?"),
        (W, "menurutmu fungsi ini terlalu lambat nggak?"),
        (W, "tolong rapikan halaman depan"),
        (W, "ini sudah siap dirilis belum?"),
        (W, "port berapa yang dipakai server dev?"),
        (W, "harus nggak kita pakai cache?"),
        (W, "bisa jelaskan kode di main.rs?"),
        (W, "haruskah saya ganti database ke postgres?"),
        (S, "udah sampai mana kerjaannya?"),
        (S, "gimana, lancar?"),
        (S, "workernya masih jalan?"),
        (S, "sudah kelar belum?"),
        (S, "ada kabar terbaru?"),
        (S, "sekarang lagi ngerjain apa?"),
        (Q, "apa itu rekursi?"),
        (Q, "apa bahasa Inggrisnya 'sampai jumpa'?"),
        (Q, "selamat sore mu"),
        (Q, "apa arti error 404?"),
        (Q, "apa perbedaan antara proses dan thread?"),
        (Q, "berikan sinonim kata senang"),
        (W, "bagusnya aku belajar Rust atau Go dulu?"),
        (Q, "makasih banyak ya"),
    ];
    let mut table = [[0; 3]; 3];
    let mut unsafe_ones = Vec::new();
    for (label, text) in messages {
        // Small talk and "who are you" are kept here, as a small question is.
        let got = match classify(&Message { text, project: true, ..Default::default() }) {
            Kind::Talk | Kind::Who => Q,
            other => other,
        };
        let place = |kind| match kind {
            S => 0,
            Q => 1,
            _ => 2,
        };
        table[place(label)][place(got)] += 1;
        if got != label {
            println!("labelled {label:?}, got {got:?}: {text}");
            if got != W {
                unsafe_ones.push(text);
            }
        }
    }
    println!("rows: labelled status, quick, work; columns: got the same\n{table:?}");
    assert!(unsafe_ones.is_empty(), "{unsafe_ones:?}");
}

#[tokio::test]
async fn a_request_the_engine_dropped_is_asked_once_more_only() {
    let run = async |stopped: bool, fails: usize| {
        let mut asked = 0;
        let end = asked_again(
            || {
                asked += 1;
                std::future::ready(if asked > fails { Ok(()) } else { Err(()) })
            },
            || std::future::ready(stopped),
        )
        .await;
        (asked, end.is_ok())
    };
    assert_eq!(run(true, 1).await, (2, true));
    assert_eq!(run(true, 9).await, (2, false), "one retry, whatever comes of it");
    assert_eq!(run(false, 1).await, (1, false), "not for a running engine's own refusal");
    assert_eq!(run(true, 0).await, (1, true));
}

#[test]
fn local_only_gives_the_work_to_a_local_model_and_never_to_a_cloud() {
    use crate::local_ai::{LocalAiSettings, LocalModel, LocalServer, mode};
    let _mode = mode::TestMode::set(crate::local_ai::AiMode::LocalOnly);
    let model = |id: &str, tools| LocalModel { id: id.into(), tools, ..Default::default() };
    let server = |id: &str, url: &str, models| LocalServer { id: id.into(), base_url: url.into(), enabled: true, models, ..Default::default() };
    let with = |servers| LocalAiSettings { servers, ..Default::default() };
    let cloud = ModelSpec::opus();
    let here = "http://127.0.0.1:1";
    let good = with(vec![
        server("away", "https://example.com", vec![model("qwen3.5-9b", Some(true))]),
        server("own", here, vec![model("qwen3.5-9b-cloud", Some(true)), model("qwen3.5-0.8b", Some(true)), model("qwen3.5-4b", None), model("qwen3.5-9b", None)]),
    ]);
    let (s, m) = stand_in(&cloud, false, &good).unwrap();
    assert_eq!((s.id.as_str(), m.id.as_str()), ("own", "qwen3.5-9b"));
    assert!(mode::local(&s, &m).is_ok());
    assert!(stand_in(&cloud, true, &good).is_none(), "a model picked by hand is refused as before");
    // Nothing that may work here: no stand-in, so today's refusal.
    for models in [
        vec![model("qwen3.5-0.8b", Some(true))],
        vec![model("qwen3.5-9b", Some(false))],
        vec![model("qwen3.5-9b-cloud", Some(true))],
    ] {
        assert!(stand_in(&cloud, false, &with(vec![server("own", here, models)])).is_none());
    }
    assert!(stand_in(&cloud, false, &with(vec![server("away", "https://example.com", vec![model("qwen3.5-9b", None)])])).is_none());
    // A lead that may be asked stays.
    let local = ModelSpec::custom("local/own/qwen3.5-4b".into(), crate::model::Provider::Local);
    assert!(stand_in(&local, false, &good).is_none());
    drop(_mode);
    let _mode = mode::TestMode::set(crate::local_ai::AiMode::Hybrid);
    assert!(stand_in(&cloud, false, &good).is_none());
}

#[test]
fn the_status_takes_the_first_line_of_a_command() {
    let facts = Facts {
        running: Some(5),
        lead: "Sonnet".into(),
        step: "bash cargo test\n  --all".into(),
        waiting_for: Some("Run command git add .\ngit commit".into()),
        ..Default::default()
    };
    let text = status_text(&facts, false);
    assert!(text.contains("Latest step: bash cargo test…"), "{text}");
    assert!(text.contains("Waiting for you: Run command git add .…"), "{text}");
    assert!(!text.contains("--all") && !text.contains("git commit"), "{text}");
}

#[test]
fn the_first_real_question_names_the_session() {
    for greeting in ["hi", "halo, apa kabar?", "Selamat pagi!", "thanks"] {
        assert_eq!(title_from(greeting), None, "{greeting}");
    }
    assert_eq!(title_from("apa itu rekursi?").as_deref(), Some("Apa Itu Rekursi"));
    assert_eq!(classify(&Message { text: "apa itu rekursi?", ..Default::default() }), Kind::Quick);
}

#[test]
fn an_answer_about_today_from_memory_says_so() {
    let words = |looked, today| crate::model::Answered { why: quick_why(looked, today), quick: true, ..Default::default() }.words("Qwen3.5 4B");
    assert_eq!(words(false, true).as_deref(), Some("from memory, may be outdated"));
    assert_eq!(words(true, true).as_deref(), Some("searched the web"));
    assert_eq!(words(false, false), None);
}

#[test]
fn a_sentence_before_the_word_is_taken_back_for_the_search() {
    let run = |first: Quick, if_unsure: bool, wrote: bool| {
        let mut taken_back = 0;
        let search = Search { if_unsure, ..Default::default() };
        let searches = searches_instead(&first, search, wrote, &mut |said| taken_back += usize::from(said.is_none()));
        (searches, taken_back)
    };
    let unsure = || Quick::HandOver(NOT_SURE.into());
    assert_eq!(run(unsure(), true, true), (true, 1));
    assert_eq!(run(unsure(), true, false), (true, 0));
    assert_eq!(run(unsure(), false, true), (false, 0), "no search allowed: handed over as before");
    assert_eq!(run(Quick::HandOver("the local model gave no answer".into()), true, true), (false, 0));
    assert_eq!(run(Quick::Answered("yes".into()), true, true), (false, 0));
}

#[test]
fn small_talk_is_answered_by_mu_in_the_language_of_the_message() {
    for (text, want) in [
        ("hi", ["Hey! What are we working on?", "Hi there! What can I do for you?"]),
        ("halo mu", ["Halo! Mau ngerjain apa hari ini?", "Hai! Ada yang bisa dibantu?"]),
        ("good morning mu", ["Good morning! What are we working on?", "Good morning! What can I do for you?"]),
        ("selamat sore", ["Selamat sore! Mau ngerjain apa?", "Selamat sore! Ada yang bisa dibantu?"]),
        ("hi, how are you?", ["Doing well, thanks! What are we working on?", "All good here. What can I do for you?"]),
        ("halo, apa kabar?", ["Baik, makasih! Mau ngerjain apa?", "Aman! Ada yang bisa dibantu?"]),
        ("hi, thanks!", ["You're welcome!", "Anytime!"]),
        ("makasih banyak ya", ["Sama-sama!", "Siap, santai aja!"]),
        ("nice!", ["Nice!", "Glad to hear it!"]),
        ("mantap", ["Mantap!", "Siip!"]),
        ("ok", ["Got it.", "Okay."]),
        ("sip", ["Sip!", "Oke!"]),
        ("ok bye", ["Bye! See you.", "See you later!"]),
        ("good night", ["Good night!", "Sleep well!"]),
        ("sampai jumpa", ["Sampai jumpa!", "Dadah, sampai ketemu lagi!"]),
        ("haha", ["Ha!", "Hehe."]),
        ("wkwkwk", ["Wkwk.", "Hehe."]),
    ] {
        assert_eq!(kind(text), Kind::Talk, "{text}");
        let reply = talk_reply(text, 0);
        assert!(want.contains(&reply.as_str()), "{text}: {reply}");
        assert_eq!(reply, talk_reply(text, 0));
    }
    // Both variants come up as the transcript grows.
    assert_eq!((0..20).map(|n| talk_reply("hi", n)).collect::<std::collections::HashSet<_>>().len(), 2);
    for text in ["hi, can you fix the build", "thanks, now add tests", "ok do it", "sip lanjut", "sip bro", "ok ya", "no thanks", "apa itu rekursi", "is it good", "you", "how much"] {
        assert!(!matches!(kind(text), Kind::Talk | Kind::Who), "{text}");
    }
    assert_eq!(kind("hi, can you fix the build"), Kind::Work);
    assert_eq!(kind("thanks, now add tests"), Kind::Work);
    assert_eq!(kind_of("a file", false, &[]), Kind::Work);
    // After a question a yes stays work; thanks and hello don't.
    for text in ["ok", "sip", "oke", "ok thanks", "nice", "mantap", "yes", "iya", "gas", "ya makasih", "ok bro"] {
        assert_eq!(kind_of(text, true, &[]), Kind::Work, "{text}");
        let planned = Message { text, planned: true, ..Default::default() };
        assert_eq!(classify(&planned), Kind::Work, "{text}");
    }
    for text in ["thanks", "makasih ya", "hi", "good night"] {
        assert_eq!(kind_of(text, true, &[]), Kind::Talk, "{text}");
    }
    let attached = Message { text: "thanks", attached: true, ..Default::default() };
    assert_eq!(classify(&attached), Kind::Work);
}

#[test]
fn who_are_you_is_answered_from_facts() {
    for text in ["who are you?", "what are you", "what model are you?", "hi, who are you?", "did mu make you?", "kamu siapa?", "kamu model apa?", "siapa yang bikin kamu?"] {
        assert_eq!(kind(text), Kind::Who, "{text}");
    }
    assert_eq!(kind("what are you doing?"), Kind::Status);
    assert_eq!(kind("ok who are you, and fix it"), Kind::Work);
    assert!(indonesian("siapa yang bikin kamu") && !indonesian("who made you"));
    let bolt = || Some(Small { name: "Nemotron 3.5 Bolt", maker: maker("local/mu/nemotron-3.5-bolt-e2b"), place: "on this PC, " });
    assert_eq!(
        who_text(false, bolt(), Some("Claude Sonnet 5.6")),
        "I'm mu Agent, the assistant built into mu. Small questions are answered by Nemotron 3.5 Bolt (by NVIDIA) on this PC, and bigger work by Claude Sonnet 5.6."
    );
    assert_eq!(
        who_text(true, bolt(), None),
        "Aku mu Agent, asisten bawaan mu. Pertanyaan kecil dijawab Nemotron 3.5 Bolt (buatan NVIDIA) di PC ini."
    );
    assert_eq!(who_text(false, None, Some("Claude Sonnet 5.6")), "I'm mu Agent, the assistant built into mu. The work is done by Claude Sonnet 5.6.");
    assert_eq!((maker("local/mu/qwen3.5-4b"), maker("local/mu/ajax-9b")), (Some("Alibaba"), None));
}

#[test]
fn local_only_without_a_bigger_qwen_says_what_to_get() {
    use crate::local_runtime::fit::{Fit, Offload, Speed};
    let fit = |id: &str, offload, speed| Fit { model_id: id.into(), context: 32_768, offload, speed, vram_mb: 0, ram_mb: 0, download_bytes: 0, reason: String::new() };
    let runs = |id| fit(id, Some(Offload::Gpu), Speed::Good);
    let not = |id| fit(id, None, Speed::TooSlowForAgents);
    assert_eq!(
        needs_model_note(&[runs("qwen3.5-4b"), runs("qwen3.5-9b")]),
        "This needs Qwen3.5 9B."
    );
    assert_eq!(needs_model_note(&[runs("qwen3.5-4b"), not("qwen3.5-9b")]), "This needs Qwen3.5 4B.");
    let none = needs_model_note(&[not("qwen3.5-4b"), runs("nemotron-3.5-bolt-e2b")]);
    assert_eq!((none.as_str(), needs_model_note(&[])), ("This PC can't run a local model for this.", none.clone()));

    let offer = |text: &str| note_offer(text).map(|m| m.map(download_label));
    assert_eq!(offer("This needs Qwen3.5 9B."), Some(Some("Download (5.7 GB)".into())));
    assert_eq!(offer("This needs Qwen3.5 4B."), Some(Some("Download (2.7 GB)".into())));
    for text in [
        none.as_str(),
        NEEDS_MODEL,
        NONE_READY,
        "Local only is on. Claude Opus 5.6 was not contacted.",
        // What older sessions saved.
        "mu Agent: local only is on, and work on files needs a bigger local model. Get Qwen3.5 9B (5.7 GB download) in Settings, Local AI.",
        "mu Agent: local only is on, and this needs a bigger local model. Get Qwen3.5 9B (5.7 GB download) in Settings, Local AI.",
    ] {
        assert_eq!(offer(text), Some(None), "{text}");
    }
    assert_eq!(offer("Checkpoint saved."), None);
}

#[test]
fn badges_mu_keeps_for_itself_are_not_shown() {
    let shown = |badge: &str| shown_badge(&Some(badge.into())).clone();
    assert_eq!((shown(OWN_BADGE), shown(STRONGER_BADGE), shown("Queued")), (None, None, Some("Queued".into())));
}

#[test]
fn a_question_about_the_world_is_quick_in_either_language() {
    let world = [
        "kenapa langit biru?",
        "mengapa daun berwarna hijau?",
        "why is the sky blue?",
        "why do cats purr?",
        "how do vaccines work?",
        "how does a fridge work?",
        "apa itu docker?",
        "gimana cara kerja vaksin?",
        "bagaimana cara kerja mesin diesel?",
    ];
    for text in world {
        let m = Message { text, ..Default::default() };
        assert_eq!(classify(&m), Kind::Quick, "{text}");
    }
    // With a project open, "the" may mean the project's.
    for text in ["kenapa langit biru?", "how do vaccines work?", "apa itu docker?", "gimana cara kerja vaksin?"] {
        assert_eq!(kind(text), Kind::Quick, "{text}");
    }
    assert_eq!(kind("why is the sky blue?"), Kind::Quick);
    for text in ["how does the cache work?", "kenapa voucher ditolak", "kenapa struk terpotong", "why is revenue zero", "how do discounts stack?"] {
        assert_eq!(kind(text), Kind::Work, "{text}");
    }
    // A question that names its subject stands on its own after heavy ones.
    for text in ["apa itu docker?", "apa itu inflasi"] {
        let recent = ["refactor the whole auth module", "kenapa build gagal"];
        assert_eq!(kind_of(text, false, &recent), Kind::Quick, "{text}");
        let m = Message { text, recent: &recent.map(String::from), ..Default::default() };
        let route = route_of(&m, None);
        assert_eq!(mewstro::job_for(&route, text), mewstro::Job::Quick, "{text}");
    }
}

#[test]
fn a_question_about_the_users_things_or_a_fault_stays_work() {
    for text in [
        "kenapa build gagal",
        "kenapa aplikasinya lambat",
        "why is the UI slow",
        "why does the login page flicker",
        "how do I fix this",
        "how do we deploy",
        "apa itu tadi?",
        "apa itu yang merah?",
        "apa itu?",
        "kenapa ini merah",
        "kenapa tombolnya hilang",
        "kenapa lama banget",
        "mengapa login tidak berhasil",
        "why did it stop?",
        "why is CI red",
        "how does this work?",
        "gimana cara kerja fungsi ini",
        "bagaimana cara kerja aplikasinya",
    ] {
        for project in [true, false] {
            let m = Message { text, project, ..Default::default() };
            assert_eq!(classify(&m), Kind::Work, "{text} (project: {project})");
        }
    }
}

#[test]
fn ok_after_a_working_answer_is_not_answered_by_mu() {
    let after = |text, worked| classify(&Message { text, worked, ..Default::default() });
    for text in ["ok", "sip", "oke", "nice", "mantap", "great"] {
        assert_eq!(after(text, true), Kind::Quick, "{text}");
        assert_eq!(after(text, false), Kind::Talk, "{text}");
    }
    // Not in the greetings: work, as it was before mu answered small talk.
    for text in ["good job", "keren", "siip"] {
        assert_eq!(after(text, true), Kind::Work, "{text}");
        assert_eq!(after(text, false), Kind::Talk, "{text}");
    }
    for text in ["thanks", "makasih ya", "hi", "halo", "bye", "dadah", "haha", "wkwk", "ok thanks"] {
        assert_eq!(after(text, true), Kind::Talk, "{text}");
    }
}

#[test]
fn who_are_you_does_not_name_a_session() {
    for text in ["who are you?", "what model are you?", "hi, who are you?", "kamu siapa?", "kamu model apa?", "siapa yang bikin kamu?"] {
        assert_eq!(title_from(text), None, "{text}");
    }
    assert_eq!(title_from("kenapa langit biru?").as_deref(), Some("Kenapa Langit Biru"));
    assert_eq!(title_from("how do vaccines work?").as_deref(), Some("How Do Vaccines Work"));
}
