//! The entry namespace: a path is a query. The fixture, the paths and what they list come from
//! the namespace study, `designs/research_notes/namespace.md`.
//!
//! The file codec turns each path into a request, and [ls] writes the answer as names. A
//! server does the same for `ls`, so these cases then run through its file calls too.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{Value, json};
use tuskdb_contracts::v1::FileOptions;
use tuskdb_core::Metadata;
use tuskdb_files::path::Codec;

use crate::audit;
use crate::deployment::Deployment;
use crate::scenario::{Cast, a_tenant_is_set_up, base64, once, open_session, text, write};

const PARTNERS: &str = "/entries/energy/batteries/works_with=northwind-energy/";

/// Acme's file options.
fn options() -> FileOptions {
    let field = |namespace: &str, name: &str| json!({"namespace": namespace, "name": name});
    let options = json!({
        "layout": [field("property", "domain"), field("outgoing", "in_topic")],
        "short_names": {
            "domain": field("property", "domain"),
            "topic": field("outgoing", "in_topic"),
            "works_with": field("outgoing", "works_with"),
            "develops": field("outgoing", "develops"),
            "developed_by": field("incoming", "develops")
        }
    });
    serde_json::from_value(options).expect("file options")
}

struct Shell<'a, M> {
    tusk: &'a Deployment<M>,
    key: &'a str,
    options: FileOptions,
}

impl<M: Metadata> Shell<'_, M> {
    fn codec(&self) -> Codec<'_> {
        Codec::new(&self.options).expect("valid options")
    }

    fn request(&self, path: &str) -> Value {
        let query = self.codec().entry_query(path);
        let query = query.unwrap_or_else(|error| panic!("{path}: {error}"));
        serde_json::to_value(query).expect("request")
    }

    /// All items of a listing, read in small pages.
    async fn list(&self, mut request: Value, part: &str) -> Vec<Value> {
        request["page_size"] = 3.into();
        let mut items = Vec::new();
        loop {
            let page = self.tusk.call(self.key, "query", request.clone()).await;
            let page = page.unwrap_or_else(|refused| panic!("{request}: {refused:?}"));
            items.extend(page[part].as_array().into_iter().flatten().cloned());
            request["cursor"] = page["next_cursor"].clone();
            if request["cursor"].is_null() {
                return items;
            }
        }
    }

    /// Names in a directory: a group ends in a slash and a file in `.md`.
    async fn ls(&self, path: &str) -> Vec<String> {
        let request = self.request(path);
        if request["select"] != "children" {
            return self.members(path).await;
        }
        let children = self.list(request, "children").await;
        let names = children.iter().map(|child| match &child["group"]["value"] {
            Value::Null => format!("{}.md", text(&child["member"]["slug"])),
            value => {
                let group = self.codec().encode(value.as_str().expect("a name"), true);
                format!("{}/", group.expect("a component"))
            }
        });
        names.collect()
    }

    /// Every entry of the selection, wherever a directory shows it.
    async fn members(&self, path: &str) -> Vec<String> {
        let mut request = self.request(path);
        request["select"] = "entries".into();
        request["layout"] = json!([]);
        let entries = self.list(request, "entries").await;
        let names = entries
            .iter()
            .map(|entry| format!("{}.md", text(&entry["slug"])));
        names.collect()
    }

    /// The fields that `.fields/` offers, with what they can do.
    async fn fields(&self, path: &str) -> Vec<String> {
        let found = self
            .list(self.request(&format!("{path}.fields/")), "fields")
            .await;
        let names = found.iter().map(|found| {
            let field = &found["field"];
            let name = field["name"]
                .as_str()
                .map_or(String::new(), |name| format!(":{name}"));
            let follow = if found["can_follow"] == true { "/" } else { "" };
            let filter = if found["can_filter"] == true { "=" } else { "" };
            format!("{}{name}{filter}{follow}", text(&field["namespace"]))
        });
        names.collect()
    }

    /// The values that `.fields/<field>/` offers, as `value count`, with a mark on those that
    /// leave something out.
    async fn values(&self, path: &str) -> Vec<String> {
        let found = self.list(self.request(path), "values").await;
        let values = found.iter().map(|found| {
            let value = found["value"].as_str().map(str::to_owned);
            let value = value.unwrap_or_else(|| found["value"].to_string());
            let narrows = if found["narrows"] == true {
                " narrows"
            } else {
                ""
            };
            format!("{value} {}{narrows}", text(&found["count"]))
        });
        values.collect()
    }

    /// Every member of a directory is a file in it or below one of its groups, and nothing
    /// else is.
    async fn covers(&self, path: &str) {
        let mut shown = BTreeSet::new();
        for name in self.ls(path).await {
            if name.ends_with('/') {
                let group = self.members(&format!("{path}{name}")).await;
                assert!(!group.is_empty(), "{path}{name}");
                shown.extend(group);
            } else {
                assert!(
                    shown.insert(name.clone()),
                    "{path}{name} is also in a group"
                );
            }
        }
        let members: BTreeSet<_> = self.members(path).await.into_iter().collect();
        assert_eq!(shown, members, "{path}");
    }
}

pub async fn paths<M: Metadata>(files: &Path, store: M) {
    let tusk = Deployment::new(store, files);
    let cast = a_tenant_is_set_up(&tusk).await;
    let at = seed(&tusk, &cast).await;
    let shell = Shell {
        tusk: &tusk,
        key: &cast.reader,
        options: options(),
    };
    a_path_is_a_query(&shell).await;
    a_directory_suggests_and_hides_nothing(&shell).await;
    the_past_has_the_same_tree(&shell, &cast, at).await;
    hidden_targets_are_not_suggested(&shell, &cast).await;
    sources_are_found_by_what_was_extracted(&shell, &cast).await;
    audit::check(&tusk, &cast.auditor, &[]).await;
}

/// Northwind, its partners and what they develop. Returns the commit that completes them.
async fn seed<M: Metadata>(tusk: &Deployment<M>, cast: &Cast) -> u64 {
    let relation = |name: &str, from: Value| {
        json!({"define_relation": {"name": name, "from_kinds": from,
            "to_kinds": ["Concept"], "strength": "weak"}})
    };
    for change in [
        relation("in_topic", json!(["Entity", "Concept"])),
        relation("develops", json!(["Entity"])),
    ] {
        let changed = tusk.call(&cast.admin, "change_catalog", once(change)).await;
        changed.expect("definition");
    }
    let page = |slug: &str, kind: &str| json!({"put": {"slug": slug, "kind": kind, "properties": {"domain": "energy"}}});
    let link = |from: &str, kind: &str, to: &str| json!({"add_relation": {"type": kind, "from": {"name": from}, "to": {"name": to}}});
    let made = write(
        tusk,
        &cast.writer,
        json!([
            page("northwind-energy", "Entity"),
            page("factorial-energy", "Entity"),
            page("quantumscape", "Entity"),
            page("batteries", "Concept"),
            page("transport", "Concept"),
            page("solid-state-battery", "Concept"),
            page("lfp-battery", "Concept"),
            // A word that happens to be the name of a page.
            {"put": {"slug": "notes", "kind": "Summary", "properties": {"develops": "lfp-battery"}}},
            link("factorial-energy", "works_with", "northwind-energy"),
            link("northwind-energy", "works_with", "quantumscape"),
            link("factorial-energy", "develops", "solid-state-battery"),
            link("factorial-energy", "develops", "lfp-battery"),
            link("quantumscape", "develops", "solid-state-battery"),
            link("factorial-energy", "in_topic", "batteries"),
            link("quantumscape", "in_topic", "batteries"),
            link("quantumscape", "in_topic", "transport"),
            link("solid-state-battery", "in_topic", "batteries"),
            link("lfp-battery", "in_topic", "batteries")
        ]),
    );
    let made = made.await.expect("the wiki");
    text(&made["commit"]["seq"]).parse().expect("sequence")
}

/// From semantic file systems: conditions narrow, and their order does not matter. Our own
/// addition: a bare relation leads to other pages, and then order matters.
async fn a_path_is_a_query(shell: &Shell<'_, impl Metadata>) {
    let both = &["lfp-battery.md", "solid-state-battery.md"][..];
    for (path, expected) in [
        (
            "/entries/topic=batteries/topic=transport/",
            &["quantumscape.md"][..],
        ),
        (
            "/entries/topic=transport/topic=batteries/",
            &["quantumscape.md"],
        ),
        (PARTNERS, &["factorial-energy.md", "quantumscape.md"]),
        (
            &format!("{PARTNERS}develops=lfp-battery/"),
            &["factorial-energy.md"],
        ),
        (&format!("{PARTNERS}develops/"), both),
        // The company was chosen for one technology and leads to all it develops.
        (&format!("{PARTNERS}develops=lfp-battery/develops/"), both),
        (
            &format!("{PARTNERS}develops/developed_by=quantumscape/"),
            &["solid-state-battery.md"],
        ),
        (
            "/entries/develops=lfp-battery/develops=solid-state-battery/",
            &["factorial-energy.md"],
        ),
        ("/entries/kind=Entity/develops/", both),
        ("/entries/develops/kind=Entity/", &[]),
        (
            "/entries/incoming:develops=quantumscape/",
            &["solid-state-battery.md"],
        ),
        // A property never turns into a link, whatever its value.
        ("/entries/property:develops=lfp-battery/", &["notes.md"]),
        // A file opens only where it is a member.
        (
            &format!("{PARTNERS}develops=lfp-battery/factorial-energy.md"),
            &["factorial-energy.md"],
        ),
        (
            &format!("{PARTNERS}develops=lfp-battery/quantumscape.md"),
            &[],
        ),
        ("/entries/domain=no-such-domain/", &[]),
    ] {
        assert_eq!(shell.ls(path).await, expected, "{path}");
    }
}

/// From logic file systems: a directory suggests how to go on and still shows what no
/// suggestion covers. Unlike there, a value that everyone shares stays in the offer.
async fn a_directory_suggests_and_hides_nothing(shell: &Shell<'_, impl Metadata>) {
    let topics = [
        "batteries/",
        "transport/",
        "batteries.md",
        "northwind-energy.md",
        "transport.md",
    ];
    let members = [
        "factorial-energy.md",
        "lfp-battery.md",
        "quantumscape.md",
        "solid-state-battery.md",
    ];
    assert_eq!(shell.ls("/entries/").await, ["energy/", "notes.md"]);
    assert_eq!(shell.ls("/entries/energy/").await, topics);
    assert_eq!(shell.ls("/entries/energy/batteries/").await, members);
    // The later level alone does not go back to the first.
    assert_eq!(shell.ls("/entries/topic=batteries/").await, members);
    for path in [
        "/entries/",
        "/entries/energy/",
        "/entries/energy/batteries/",
    ] {
        shell.covers(path).await;
    }

    // Both technologies are worth knowing. Only one of them is a useful next condition.
    let develops = format!("{PARTNERS}.fields/develops/");
    let offered = ["lfp-battery 1 narrows", "solid-state-battery 2"];
    assert_eq!(shell.values(&develops).await, offered);
    let answer = shell
        .tusk
        .call(shell.key, "query", shell.request(&develops))
        .await;
    let offer = &answer.expect("values")["available"];
    assert_eq!(
        (&offer["can_filter"], &offer["can_follow"]),
        (&json!(true), &json!(true))
    );

    // The path has used up the domain. A relation can be tested again, or followed.
    let at_partners = [
        "incoming:works_with=/",
        "kind=",
        "outgoing:develops=/",
        "outgoing:in_topic=/",
        "outgoing:works_with=/",
        "system:access_label=",
    ];
    assert_eq!(shell.fields(PARTNERS).await, at_partners);
    let reached = shell.fields(&format!("{PARTNERS}develops/")).await;
    assert!(
        reached.contains(&"property:domain=".to_owned()),
        "{reached:?}"
    );
    let domain = "/entries/works_with=northwind-energy/.fields/domain/";
    assert_eq!(shell.values(domain).await, ["energy 2"]);
}

/// A commit in front of the path shows the tree as it was.
async fn the_past_has_the_same_tree(shell: &Shell<'_, impl Metadata>, cast: &Cast, at: u64) {
    let update = json!([
        {"put": {"slug": "aurora-motors", "kind": "Entity", "properties": {"domain": "mobility"}}},
        {"put": {"slug": "sodium-battery", "kind": "Concept"}},
        {"add_relation": {"type": "works_with", "from": {"name": "aurora-motors"},
            "to": {"name": "northwind-energy"}}},
        {"add_relation": {"type": "develops", "from": {"name": "aurora-motors"},
            "to": {"name": "sodium-battery"}}}
    ]);
    write(shell.tusk, &cast.writer, update)
        .await
        .expect("a new partner");
    let everywhere = "entries/works_with=northwind-energy/develops/";
    let before = ["lfp-battery.md", "solid-state-battery.md"];
    let now = [
        "lfp-battery.md",
        "sodium-battery.md",
        "solid-state-battery.md",
    ];
    assert_eq!(shell.ls(&format!("/{everywhere}")).await, now);
    assert_eq!(shell.ls(&format!("/@c{at}/{everywhere}")).await, before);
    assert_eq!(
        shell.ls(&format!("/@c{at}/entries/")).await,
        ["energy/", "notes.md"]
    );
    // The new partner is outside the topic, so nothing changes there.
    assert_eq!(shell.ls(&format!("{PARTNERS}develops/")).await, before);
    shell.covers("/entries/").await;
}

/// What a reader may not see is in no listing, no offer and no count.
async fn hidden_targets_are_not_suggested(shell: &Shell<'_, impl Metadata>, cast: &Cast) {
    let update = json!([
        {"put": {"slug": "silicon-anode", "kind": "Concept", "access_label": "confidential",
            "properties": {"domain": "research"}}},
        {"add_relation": {"type": "develops", "from": {"name": "quantumscape"},
            "to": {"name": "silicon-anode"}}},
        {"add_relation": {"type": "in_topic", "from": {"name": "notes-on-anodes"},
            "to": {"name": "silicon-anode"}}}
    ]);
    let mut update = update;
    let page = json!({"put": {"slug": "notes-on-anodes", "kind": "Concept",
        "properties": {"domain": "energy"}}});
    update.as_array_mut().expect("updates").insert(1, page);
    write(shell.tusk, &cast.writer, update)
        .await
        .expect("a secret technology");
    let guest = Shell {
        key: &cast.guest,
        options: options(),
        ..*shell
    };
    let develops = format!("{PARTNERS}develops/");
    let offers = format!("{PARTNERS}.fields/develops/");
    assert_eq!(shell.ls(&develops).await.len(), 3);
    assert_eq!(
        guest.ls(&develops).await,
        ["lfp-battery.md", "solid-state-battery.md"]
    );
    let offered = guest.values(&offers).await;
    assert_eq!(offered, ["lfp-battery 1 narrows", "solid-state-battery 2"]);
    assert!(
        shell
            .ls("/entries/")
            .await
            .contains(&"research/".to_owned())
    );
    assert!(
        !guest
            .ls("/entries/")
            .await
            .contains(&"research/".to_owned())
    );
    // A page in a hidden topic is not lost: it moves up as a file.
    let (hidden, page) = ("silicon-anode/".to_owned(), "notes-on-anodes.md".to_owned());
    let topics = shell.ls("/entries/energy/").await;
    assert!(
        topics.contains(&hidden) && !topics.contains(&page),
        "{topics:?}"
    );
    let topics = guest.ls("/entries/energy/").await;
    assert!(
        !topics.contains(&hidden) && topics.contains(&page),
        "{topics:?}"
    );
    guest.covers("/entries/").await;
    guest.covers("/entries/energy/").await;
    let nothing = guest.ls("/entries/develops=silicon-anode/").await;
    assert!(nothing.is_empty());
}

/// From semantic file systems: a report is found by its author and a mail by its sender.
/// There the file system reads the files. Here an extractor outside TuskDB does.
async fn sources_are_found_by_what_was_extracted(shell: &Shell<'_, impl Metadata>, cast: &Cast) {
    let tusk = shell.tusk;
    let file = |origin: &str, body: &str| {
        json!({"origin": origin, "media_type": "application/octet-stream",
            "data": base64(body.as_bytes())})
    };
    let files = json!({"files": [
        file("reports/northwind-battery-2026.pdf", "a report"),
        file("mail/inbox/0910.eml", "a mail")
    ]});
    let captured = tusk.call(&cast.connector, "capture", once(files)).await;
    let captured = captured.expect("two files");
    let session = open_session(tusk, &cast.extractor).await;
    let mut made = Vec::new();
    for (file, extracted) in [
        (0, json!({"author": "Northwind", "year": 2026})),
        (1, json!({"from": "cto@northwind.com"})),
    ] {
        let body = extracted.to_string();
        let body = tusk
            .upload(&cast.extractor, &session, body.as_bytes())
            .await;
        made.push(json!({"put_representation": {
            "revision": captured["files"][file]["revision"], "producer": "transducer",
            "producer_version": "1", "config_hash": "0", "text": body, "extracted": extracted}}));
    }
    write(tusk, &cast.extractor, made.into())
        .await
        .expect("two texts");

    let ids = async |path: &str| {
        let mut request = shell.request(path);
        request["select"] = "entries".into();
        request["layout"] = json!([]);
        let entries = shell.list(request, "entries").await;
        let ids = entries.iter().map(|entry| entry["entry_id"].clone());
        ids.collect::<Vec<_>>()
    };
    let source = |n: usize| captured["files"][n]["source"].clone();
    let report = "/entries/extracted:author=Northwind/";
    assert_eq!(ids(report).await, [source(0)]);
    assert_eq!(
        ids(&format!("{report}extracted:year=~2026/")).await,
        [source(0)]
    );
    assert!(
        ids(&format!("{report}extracted:year=2026/"))
            .await
            .is_empty()
    );
    let mail = "/entries/kind=Source/extracted:from=cto%40northwind.com/";
    assert_eq!(ids(mail).await, [source(1)]);
    let years = shell
        .values("/entries/kind=Source/.fields/extracted:year/")
        .await;
    assert_eq!(years, ["2026.0 1 narrows"]);
    let fields = shell.fields("/entries/kind=Source/").await;
    assert_eq!(
        fields[..3],
        ["extracted:author=", "extracted:from=", "extracted:year="]
    );
}
