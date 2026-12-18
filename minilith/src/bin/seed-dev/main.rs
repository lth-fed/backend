//! Seed the dev database with the same activities, groups, and ticket
//! kinds the frontend's `lib/api/*.ts` mock data uses (as of 2026-05-25), so a freshly
//! migrated DB renders the demo screens against real backend data.
//!
//! Idempotent: every insert is `on conflict do nothing` or `on conflict do update` so re-running
//! is safe. Run with `cargo run --bin seed-dev` (from `minilith/`).
//!
//! Adding new fixtures: extend the data tables at the top of `seed()`
//! and re-run. The activities reference user/group/image rows by id, so
//! keep the constants consistent if you add more.

#![allow(
    clippy::expect_used,
    clippy::min_ident_chars,
    clippy::too_many_lines,
    clippy::doc_markdown,
    // öre
    clippy::inconsistent_digit_grouping,
    reason = "fixture script: panicking on bad static input is fine, the data tables are intentionally large, and short loop bindings (`a`, `k`) read more cleanly than full words in tight scopes."
)]

mod data;

use std::collections::HashMap;
use std::sync::Arc;

use color_eyre::eyre::WrapErr as _;
use fed_auth_verifier::EXTERNAL_VALIDATION_USER_ID;
use minilith::admin_addons::save_base_price_addon;
use minilith::{Context, ContextWrapper, InternationalizedString};
use sqlx::postgres::types::{PgLTree, PgMoney};
use sqlx::types::Json;
use sqlx::types::time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

const LOGO_IMG: Uuid = Uuid::from_u128(0x7c315a13_eff7_4268_89b9_5e072611ea21);
const TESTING_ID_XOR: u128 = 0x7e57_0000_0000_0000_0000_0000_0000_0000;
/// Counter-sale purchaser used by the physical sales flow when no buyer is supplied.
const ANONYMOUS_BUYER: &str = "internal:anonymous-physical-sales";

#[derive(Clone, Copy)]
struct SeedNamespace {
    root_path: &'static str,
    name_prefix: &'static str,
    id_xor: u128,
}

impl SeedNamespace {
    fn path(self, path: &str) -> String {
        let suffix = path
            .strip_prefix("tlth")
            .expect("all fixture paths are below tlth");
        format!("{}{suffix}", self.root_path)
    }

    fn id(self, id: Uuid) -> Uuid {
        Uuid::from_u128(id.as_u128() ^ self.id_xor)
    }
}

const MAIN_NAMESPACE: SeedNamespace = SeedNamespace {
    root_path: "tlth",
    name_prefix: "",
    id_xor: 0,
};
const EXTERNAL_VALIDATION_NAMESPACE: SeedNamespace = SeedNamespace {
    // PostgreSQL ltree labels (and SQLx's parser) do not permit hyphens.
    root_path: "testing_tlth",
    name_prefix: "Testing – ",
    id_xor: TESTING_ID_XOR,
};

/// Shared image id every seed group + activity points at, to avoid
/// re-uploading the same placeholder per row.
async fn seed_image(ctx: &ContextWrapper) -> color_eyre::Result<()> {
    sqlx::query!(
        "insert into images (id, size, url) values ($1, 0, $2) on conflict do nothing",
        LOGO_IMG,
        "https://picsum.photos/seed/group-logo/512/512"
    )
    .execute(&ctx.db)
    .await
    .wrap_err("seed image")?;
    Ok(())
}

async fn seed_group_namespace(
    ctx: &ContextWrapper,
    namespace: SeedNamespace,
) -> color_eyre::Result<()> {
    let groups: &[(&str, &str, &str, &str)] = &[
        (
            "tlth",
            "TLTH",
            "Teknologkåren vid Lunds Tekniska Högskola",
            "Teknologkåren at LTH",
        ),
        (
            "tlth.f",
            "F-sektionen",
            "Sektionen för Teknisk Fysik, Teknisk Matematik, Teknisk Nanovetenskap samt masterprogrammen Photonics, Nanoscience, Machine Learning Systems och Control and Large Scale Accelerators and Lasers.",
            "Section of Engineering Physics, Engineering Mathematics, Engineering Nanoscience and the master programs Photonics, Nanoscience, Machine Learning Systems and Control and Large Scale Accelerators and Lasers.",
        ),
        (
            "tlth.e",
            "E-sektionen",
            "Sektionen för Elektroteknik, Medicin och Teknik samt mastersprogrammen Embedded Electronics Engineering och Wireless Communication.",
            "Section for Electrical Engineering, Medicine and Technology and the master's programs Embedded Electronics Engineering and Wireless Communication.",
        ),
        (
            "tlth.e.alkoholforradet",
            "Alkoholförrådet",
            "Där godsakerna lagras",
            "Where the goodies are stored",
        ),
        (
            "tlth.m",
            "Maskinsektionen",
            "Sektionen för Maskinteknik, Maskinteknik med teknisk design samt masterprogrammen Production and Material Engineering och Sustainable Energy Engineering.",
            "Section of Mechanical Engineering, Mechanical Engineering with Technical Design and the master programs Production and Material Engineering and Sustainable Energy Engineering.",
        ),
        (
            "tlth.v",
            "V-sektionen",
            "Sektionen för Väg- och Vattenbyggnad, Lantmäteri, Brandingenjör, Riskhantering samt masterprogrammen Fire Safety Engineering, Disaster Risk Management, Climate Change Adaption och Energy-efficient and Environmental Building Design.",
            "The Department of Civil Engineering, Surveying, Fire Engineering, Risk Management, and the master's programs in Fire Safety Engineering, Disaster Risk Management, Climate Change Adaptation, and Energy-efficient and Environmental Building Design.",
        ),
        (
            "tlth.a",
            "A-sektionen",
            "Sektionen för Arkitektur och Industridesign samt masterprogrammen Sustainable Urban Design, Industrial Design, Architecture och Digital Architecture and Emergent Futures.",
            "The Section for Architecture and Industrial Design and the Master's programs Sustainable Urban Design, Industrial Design, Architecture and Digital Architecture and Emergent Futures.",
        ),
        (
            "tlth.k",
            "K-sektionen",
            "Sektionen för Kemiteknik, Bioteknik och kandidatprogrammet i livsmedelsteknik samt masterprogrammen Biotechnology, Food Technology and Nutrition, Food Innovation and Product design, Pharmaceutical Technology: Discovery, Development and Production och Food Systems.",
            "Section for Chemical Engineering, Biotechnology and the Bachelor's program in Food Technology and the Master's programs Biotechnology, Food Technology and Nutrition, Food Innovation and Product design, Pharmaceutical Technology: Discovery, Development and Production and Food Systems.",
        ),
        (
            "tlth.d",
            "D-sektionen",
            "Sektionen för Datateknik och Informations- och kommunikationsteknik samt masterprogrammet Virtual Reality and Augmented Reality.",
            "Section for Computer Science and Information and Communication Technology and the Master program Virtual Reality and Augmented Reality.",
        ),
        (
            "tlth.doct",
            "Doct-sektionen",
            "Sektionen för alla doktorander vid LTH.",
            "The section for all PhD students at LTH.",
        ),
        (
            "tlth.ing",
            "Sektionen för högskoleingenjörsstudenter",
            "Sektionen för högskoleingenjörsstudenter, Tekniskt och Naturvetenskapligt basår och masterprogrammet Mastersprogrammet Energy-Efficient and Environmental Building Design.",
            "Section for Bachelor of Science in Engineering, Bachelor of Science in Technology and Master of Science in Energy-Efficient and Environmental Building Design.",
        ),
        (
            "tlth.w",
            "W-sektionen",
            "Sektionen för Ekosystemteknik, Risk säkerhet och krishantering samt masterprogrammen Water Resources, Environmental Sciences, Policy and Management, Environmental Management and Policy och Membrane Engineering for Sustainable Development.",
            "Section of Ecosystem Engineering, Risk Security and Crisis Management and the Master programs Water Resources, Environmental Sciences, Policy and Management, Environmental Management and Policy and Membrane Engineering for Sustainable Development.",
        ),
        (
            "tlth.i",
            "I-sektionen",
            "Sektionen för Industriell ekonomi och masterprogrammet Logistics and Supply Chain Management.",
            "Section for Industrial Economics and the Master's program Logistics and Supply Chain Management.",
        ),
    ];
    for (path, name, sv_desc, en_desc) in groups {
        let path = namespace.path(path);
        // root + guilds (second level) get a payout account
        let depth = path.matches('.').count() + 1;
        let name = format!("{}{name}", namespace.name_prefix);
        let name = serde_json::json!({ "en": name, "sv": name });
        let description = serde_json::json!({ "en": en_desc, "sv": sv_desc });
        let path = path.parse::<PgLTree>().wrap_err("parse path")?;
        let group_id = sqlx::query_scalar!(
            "insert into groups (path, name, description, logo_id, deleted)
             values ($1, $2, $3, $4, false)
             on conflict (path) do update set
                name = excluded.name,
                description = excluded.description
             returning id",
            path,
            name,
            description,
            LOGO_IMG,
        )
        .fetch_one(&ctx.db)
        .await
        .wrap_err_with(|| format!("seed group {path}"))?;

        // Payout account for the root + guilds (second level). Activities and
        // their products reference a sales target, so one must exist before the
        // admin API (or this seed) can create anything.
        if depth <= 2 {
            let sales_target_id = Uuid::from_u128(
                group_id.as_u128() ^ 0x53_41_4c_45_53_5f_54_41_52_47_45_54_5f_5f_5f_5f,
            );
            sqlx::query!(
                "insert into sales_targets (id, group_id, email, iban)
                 values ($1, $2, 'informationschef@esek.se', 'SE48 8000 0831 3907 4120 7096')
                 on conflict (id) do nothing",
                sales_target_id,
                group_id,
            )
            .execute(&ctx.db)
            .await
            .wrap_err_with(|| format!("seed sales target {path}"))?;
        }
    }
    Ok(())
}

/// Look up a group id by path. Groups must already be seeded.
async fn group_id(ctx: &ContextWrapper, path: &str) -> color_eyre::Result<Uuid> {
    let path = path.parse::<PgLTree>().wrap_err("parse path")?;
    let row = sqlx::query!("select id from groups where path = $1", path)
        .fetch_one(&ctx.db)
        .await
        .wrap_err_with(|| format!("lookup group {path}"))?;
    Ok(row.id)
}

/// Test users + pre-seeded group memberships. Names are encrypted using
/// the same nonce + chacha20 setup the auth callback uses, so re-signing
/// in via the test provider doesn't replace them. Memberships are
/// inserted directly (rather than relying on `demo.csv` + auth callback)
/// so every seeded user can immediately see seeded activities without
/// the demo-csv detour — the activity-list query requires membership in
/// a group that's allowed to purchase one of the activity's kinds.
async fn seed_users(ctx: &ContextWrapper) -> color_eyre::Result<()> {
    let users: &[(&str, &str, &str, bool)] = &[
        ("test:si1234mc-s", "Simon Mechler", "tlth.d", false),
        ("test:ma5657ed-s", "Max Edman", "tlth.e", false),
        ("test:er7826an-s", "Erik Andersson", "tlth.e", false),
        (
            EXTERNAL_VALIDATION_USER_ID,
            "External validation",
            "testing_tlth.e",
            false,
        ),
        ("email:e@example.org", "E administrator", "tlth.e", true),
        (
            "email:e@example.org",
            "E administrator",
            "tlth.e.alkoholforradet",
            true,
        ),
        ("email:tlth@example.org", "TLTH administrator", "tlth", true),
        (
            "email:informationschef@esek.se",
            "Informationschef E-sektionen",
            "tlth",
            true,
        ),
    ];
    for (id, name, guild_path, is_admin) in users {
        let name_bytes = ctx.encrypt(name);
        let lang_bytes = ctx.encrypt("");
        sqlx::query!(
            "insert into users (id, name, language) values ($1, $2, $3)
             on conflict (id) do update set name = excluded.name, language = excluded.language",
            id,
            name_bytes,
            lang_bytes
        )
        .execute(&ctx.db)
        .await
        .wrap_err_with(|| format!("seed user {id}"))?;

        let membership_group_id = group_id(ctx, guild_path).await?;
        sqlx::query!(
            "insert into group_memberships (user_id, group_id) values ($1, $2)
             on conflict do nothing",
            id,
            membership_group_id,
        )
        .execute(&ctx.db)
        .await
        .wrap_err_with(|| format!("seed membership {id} -> {guild_path}"))?;

        if *is_admin {
            sqlx::query!(
                "insert into group_adminships (user_id, group_id) values ($1, $2)
                 on conflict do nothing",
                id,
                membership_group_id,
            )
            .execute(&ctx.db)
            .await
            .wrap_err_with(|| format!("seed adminship {id} -> {guild_path}"))?;
        }
    }
    Ok(())
}

struct ActivitySeed<'a> {
    id: Uuid,
    creator_path: &'a str,
    host_paths: &'a [&'a str],
    responsible_name: &'a str,
    responsible_contact: &'a str,
    title_en: &'a str,
    title_sv: &'a str,
    description_en: &'a str,
    description_sv: &'a str,
    location_en: &'a str,
    location_sv: &'a str,
    time_start: OffsetDateTime,
    time_end: OffsetDateTime,
    image_url: &'a str,
    max_tickets: i32,
    ticket_kinds: &'a [TicketKindSeed<'a>],
}

struct TicketKindSeed<'a> {
    id: Uuid,
    name_en: &'a str,
    name_sv: &'a str,
    /// Öre (i64). The schema stores this as `money`; PgMoney serialises
    /// it as an int64 of minor units.
    price_ore: i64,
    purchasing_start: OffsetDateTime,
    purchasing_stop: OffsetDateTime,
    max_tickets: i32,
}

/// Parse an RFC 3339 timestamp string at compile-call-site. Panics if
/// the literal is malformed — fine for fixture data where the strings
/// are static.
fn dt(rfc3339: &str) -> OffsetDateTime {
    OffsetDateTime::parse(rfc3339, &Rfc3339).expect("valid rfc3339 datetime")
}

/// Sales target (payout account) + its guild, used by both the activity and
/// its products. Fixture groups have no dedicated target, so fall back to
/// whichever target the migration created.
async fn sales_target(ctx: &ContextWrapper, group_id: Uuid) -> color_eyre::Result<(Uuid, Uuid)> {
    let row = sqlx::query!(
        // payout goes through the closest ancestor guild's target
        "select target.id, target.group_id
         from sales_targets target
         inner join groups payout_group on payout_group.id = target.group_id
         inner join groups creator on creator.id = $1
         order by (payout_group.path @> creator.path) desc, nlevel(payout_group.path) desc, target.id
         limit 1",
        group_id
    )
    .fetch_one(&ctx.db)
    .await
    .wrap_err("lookup sales target")?;
    Ok((row.id, row.group_id))
}

/// Bookkeeping/product tags the admin UI can allocate prices to. Seeded once per group.
const PRODUCT_TAGS: &[(&str, &str)] = &[
    ("Öl", "Beer"),
    ("Vin", "Wine"),
    (
        "Annan jäst alkoholdryck",
        "Other fermented alcoholic beverage",
    ),
    ("Sprit", "Spirits"),
    ("Spritdryck", "Beverage with spirits"),
    ("Lättdryck", "Non-alcoholic"),
    ("Mat", "Food"),
];

async fn seed_product_tags(ctx: &ContextWrapper, group_id: Uuid) -> color_eyre::Result<()> {
    for (sv, en) in PRODUCT_TAGS {
        let name = serde_json::json!({ "sv": sv, "en": en });
        sqlx::query!(
            "insert into product_tags (id, group_id, hidden, name)
             select uuidv4(), $1, false, $2::jsonb
             where not exists (
                 select 1 from product_tags tag
                 where tag.group_id = $1 and tag.name = $2::jsonb
             )",
            group_id,
            name,
        )
        .execute(&ctx.db)
        .await
        .wrap_err_with(|| format!("seed product tag {sv}"))?;
    }
    Ok(())
}

/// Products need a bookkeeping tag owned by their group; create the default
/// "Ticket" tag once per guild and return it.
async fn bookkeeping_tag(ctx: &ContextWrapper, group_id: Uuid) -> color_eyre::Result<Uuid> {
    seed_product_tags(ctx, group_id).await?;
    sqlx::query!(
        "insert into product_tags (id, group_id, hidden, name)
         select uuidv4(), $1, false, '{\"en\": \"Ticket\"}'::jsonb
         where not exists (select 1 from product_tags tag where tag.group_id = $1)",
        group_id,
    )
    .execute(&ctx.db)
    .await
    .wrap_err("seed bookkeeping tag")?;
    let id = sqlx::query_scalar!(
        "select id from product_tags where group_id = $1 order by id limit 1",
        group_id
    )
    .fetch_one(&ctx.db)
    .await
    .wrap_err("lookup bookkeeping tag")?;
    Ok(id)
}

async fn seed_activities(ctx: &ContextWrapper, namespace: SeedNamespace) -> color_eyre::Result<()> {
    let activities: &[ActivitySeed] = &[
        ActivitySeed {
            id: Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_0000_000a),
            creator_path: "tlth.a",
            host_paths: &["tlth.f"],
            responsible_name: "Simon Mechler",
            responsible_contact: "mailto:e@example.org",
            title_en: "Other sitting kinda",
            title_sv: "Annan sittning typ",
            description_en: "english: Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore et dolore magna aliqua.",
            description_sv: "svenska:Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore et dolore magna aliqua.",
            location_en: "Gasque Hall",
            location_sv: "Gasque-salen",
            time_start: dt("2129-06-15T17:00:00Z"),
            time_end: dt("2129-06-15T23:00:00Z"),
            image_url: "https://picsum.photos/seed/home-a/640/360",
            max_tickets: 200,
            ticket_kinds: &[
                TicketKindSeed {
                    id: Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_a000_0001),
                    name_en: "Standard",
                    name_sv: "Standard",
                    price_ore: 120_00,
                    purchasing_start: dt("2026-05-20T00:00:00Z"),
                    purchasing_stop: dt("2026-06-15T12:00:00Z"),
                    max_tickets: 150,
                },
                TicketKindSeed {
                    id: Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_a000_0002),
                    name_en: "VIP",
                    name_sv: "VIP",
                    price_ore: 220_00,
                    purchasing_start: dt("2026-05-20T00:00:00Z"),
                    purchasing_stop: dt("2126-06-15T12:00:00Z"),
                    max_tickets: 5,
                },
                TicketKindSeed {
                    id: Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_a000_0003),
                    name_en: "Sponsor",
                    name_sv: "Sponsor",
                    price_ore: 0,
                    purchasing_start: dt("2026-05-20T00:00:00Z"),
                    purchasing_stop: dt("2126-06-15T12:00:00Z"),
                    max_tickets: 50,
                },
            ],
        },
        ActivitySeed {
            id: Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_0000_000b),
            creator_path: "tlth.d",
            host_paths: &[],
            responsible_name: "Simon Mechler",
            responsible_contact: "mailto:e@example.org",
            title_en: "Spring fest",
            title_sv: "Vårfest",
            description_en: "english: Ut enim ad minim veniam, quis nostrud exercitation ullamco laboris nisi ut aliquip ex ea commodo consequat.",
            description_sv: "svenska: Ut enim ad minim veniam, quis nostrud exercitation ullamco laboris nisi ut aliquip ex ea commodo consequat.",
            location_en: "Kårhuset",
            location_sv: "Kårhuset",
            time_start: dt("2026-06-22T21:00:00Z"),
            time_end: dt("2026-06-23T02:00:00Z"),
            image_url: "https://picsum.photos/seed/home-b/640/360",
            max_tickets: 400,
            ticket_kinds: &[
                TicketKindSeed {
                    id: Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_b000_0001),
                    name_en: "Early bird",
                    name_sv: "Early bird",
                    price_ore: 80_00,
                    purchasing_start: dt("2026-05-20T00:00:00Z"),
                    purchasing_stop: dt("2026-06-01T00:00:00Z"),
                    max_tickets: 100,
                },
                TicketKindSeed {
                    id: Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_b000_0002),
                    name_en: "Standard",
                    name_sv: "Standard",
                    price_ore: 110_00,
                    purchasing_start: dt("2026-06-01T00:00:00Z"),
                    purchasing_stop: dt("2026-06-22T12:00:00Z"),
                    max_tickets: 250,
                },
                TicketKindSeed {
                    id: Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_b000_0003),
                    name_en: "After party",
                    name_sv: "Eftersläpp",
                    price_ore: 50_00,
                    purchasing_start: dt("2026-06-15T00:00:00Z"),
                    purchasing_stop: dt("2026-06-23T01:00:00Z"),
                    max_tickets: 50,
                },
            ],
        },
        ActivitySeed {
            id: Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_0000_000c),
            creator_path: "tlth.i",
            host_paths: &[],
            responsible_name: "Simon Mechler",
            responsible_contact: "mailto:e@example.org",
            title_en: "Tuesday pub",
            title_sv: "Tisdagspub",
            description_en: "Duis aute irure dolor in reprehenderit in voluptate velit esse cillum dolore eu fugiat nulla pariatur.",
            description_sv: "Duis aute irure dolor in reprehenderit in voluptate velit esse cillum dolore eu fugiat nulla pariatur.",
            location_en: "Pub lokal",
            location_sv: "Pub-lokalen",
            time_start: dt("2026-06-29T18:00:00Z"),
            time_end: dt("2026-06-29T23:00:00Z"),
            image_url: "https://picsum.photos/seed/home-c/640/360",
            max_tickets: 100,
            ticket_kinds: &[
                TicketKindSeed {
                    id: Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_c000_0001),
                    name_en: "Entry",
                    name_sv: "Tillträde",
                    price_ore: 40_00,
                    purchasing_start: dt("2026-06-15T00:00:00Z"),
                    purchasing_stop: dt("2026-06-29T17:00:00Z"),
                    max_tickets: 80,
                },
                TicketKindSeed {
                    id: Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_c000_0002),
                    name_en: "Member",
                    name_sv: "Medlem",
                    price_ore: 0,
                    purchasing_start: dt("2026-06-15T00:00:00Z"),
                    purchasing_stop: dt("2026-06-29T17:00:00Z"),
                    max_tickets: 20,
                },
            ],
        },
        // Replace the placeholder fields with E-sektionen's activity data.
        ActivitySeed {
            id: Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_0000_000d),
            creator_path: "tlth.e",
            host_paths: &[],
            responsible_name: "Erik Andersson",
            responsible_contact: "mailto:e@example.org",
            title_en: "Egogille",
            title_sv: "Hybrisgille",
            description_en: "Roligt gille tror jag. Go dryck. Några klägg",
            description_sv: "Fun gille i think. Good drinks. Some klägg",
            location_en: "Edekvata",
            location_sv: "Edekvata",
            time_start: dt("2027-02-05T18:00:00Z"),
            time_end: dt("2027-02-05T23:00:00Z"),
            image_url: "https://picsum.photos/seed/home-e/640/360",
            max_tickets: 1,
            ticket_kinds: &[],
        },
    ];

    // Per-activity image rows; the URL differs across the four so we
    // can't reuse a single image_id like the groups do. The image id is
    // derived deterministically from the activity id so re-runs hit the
    // same row (idempotency).
    let mut image_ids: HashMap<&str, Uuid> = HashMap::new();
    for a in activities {
        let activity_id = namespace.id(a.id);
        let id = Uuid::from_u128(
            activity_id.as_u128() ^ 0x49_4d_47_5f_53_45_45_44_49_44_5f_5f_5f_5f_5f_5f,
        );
        sqlx::query!(
            "insert into images (id, size, url) values ($1, 0, $2) on conflict do nothing",
            id,
            a.image_url,
        )
        .execute(&ctx.db)
        .await
        .wrap_err("seed activity image")?;
        image_ids.insert(a.image_url, id);
    }

    // Allow every seeded ticket_kind to be purchased by anyone under
    // the namespace root. Without rows in `ticket_kind_allowed_groups` the
    // activity-list inner join finds no matches and the homepage stays
    // empty.
    let root_path = namespace.path("tlth");
    let root_id = group_id(ctx, &root_path).await?;

    for a in activities {
        let activity_id = namespace.id(a.id);
        let creator_path = namespace.path(a.creator_path);
        let creator_id = group_id(ctx, &creator_path).await?;
        let image_id = *image_ids.get(a.image_url).expect("inserted above");
        let title = serde_json::json!({ "en": a.title_en, "sv": a.title_sv });
        let description = serde_json::json!({ "en": a.description_en, "sv": a.description_sv });
        let location_name = serde_json::json!({ "en": a.location_en, "sv": a.location_sv });
        let (sales_target_id, sales_group_id) = sales_target(ctx, creator_id).await?;
        let tag_id = bookkeeping_tag(ctx, sales_group_id).await?;

        // `activities.base_ticket` is NOT NULL: it's the product that decides who
        // may see the activity. The admin API creates an `activity_visibility`
        // product for every new activity, so mirror that here. The id is derived
        // from the activity id to keep re-runs idempotent.
        let base_ticket_id = Uuid::from_u128(
            activity_id.as_u128() ^ 0x42_41_53_45_54_49_43_4b_45_54_5f_5f_5f_5f_5f_5f,
        );
        let base_name = serde_json::from_value::<HashMap<String, String>>(title.clone())?;
        sqlx::query!(
            "insert into products
                (id, group_id, kind, name, description, sales_organization,
                 sales_stock, stock_unit, stock_price, max_uses,
                 sales_start, sales_stop, resale_start, resale_stop)
             values ($1, $2, 'activity_visibility', $3, $4, $5, 0, 'st', 0, 1,
                     $6, $7, $7, $7)
             on conflict (id) do update set
                name = excluded.name,
                description = excluded.description,
                sales_start = excluded.sales_start,
                sales_stop = excluded.sales_stop",
            base_ticket_id,
            sales_group_id,
            title,
            description,
            sales_target_id,
            a.time_start,
            a.time_end,
        )
        .execute(&ctx.db)
        .await
        .wrap_err_with(|| format!("seed base ticket {base_ticket_id}"))?;
        let mut txn = ctx.db.begin().await?;
        save_base_price_addon(
            &mut txn,
            base_ticket_id,
            &InternationalizedString(base_name),
            0,
            std::slice::from_ref(&tag_id),
            &[PgMoney(0)],
        )
        .await
        .map_err(|error| color_eyre::eyre::eyre!("seed base price add-on: {error:?}"))?;
        txn.commit().await?;
        // The `location` composite type doesn't have a clean sqlx
        // mapping for inserts via the macro, so we build it inline with
        // ROW(name, directions, coordinate, url)::location. Upsert
        // semantics so re-runs pick up updated fixture data. Inserting the
        // creator into activity_hosts in the same statement preserves the
        // activity-host invariant atomically.
        sqlx::query!(
            "with upserted_activity as (
             insert into activities
                (id, responsible_name, responsible_contact, sales_target_id, title, description, location,
                 time_start, time_end, image_id, is_hidden, max_tickets_per_user, base_ticket)
             values ($1, $2, $3, $4,
                 $5, $6, row($7::jsonb, null, null, null)::location, $8, $9, $10, false, $11, $12)
             on conflict (id) do update set
                responsible_name = excluded.responsible_name,
                responsible_contact = excluded.responsible_contact,
                sales_target_id = excluded.sales_target_id,
                title = excluded.title,
                description = excluded.description,
                location = excluded.location,
                time_start = excluded.time_start,
                time_end = excluded.time_end,
                image_id = excluded.image_id,
                is_hidden = excluded.is_hidden,
                max_tickets_per_user = excluded.max_tickets_per_user
             returning id
             )
             insert into activity_hosts (activity_id, group_id)
             select id, $13 from upserted_activity
             on conflict do nothing",
            activity_id,
            a.responsible_name,
            a.responsible_contact,
            sales_target_id,
            title,
            description,
            location_name,
            a.time_start,
            a.time_end,
            image_id,
            a.max_tickets,
            base_ticket_id,
            creator_id,
        )
        .execute(&ctx.db)
        .await
        .wrap_err_with(|| format!("seed activity {activity_id}"))?;

        sqlx::query!(
            "insert into product_activity_assignments (activity_id, product_id)
             values ($1, $2) on conflict do nothing",
            activity_id,
            base_ticket_id,
        )
        .execute(&ctx.db)
        .await
        .wrap_err("seed base ticket assignment")?;

        for path in a.host_paths {
            let host_path = namespace.path(path);
            let group_id = group_id(ctx, &host_path).await?;
            sqlx::query!(
                "insert into activity_hosts (activity_id, group_id) values ($1, $2) on conflict do nothing",
                activity_id,
                group_id,
            )
            .execute(&ctx.db)
            .await
            .wrap_err("seed activity host")?;
        }

        for k in a.ticket_kinds {
            let ticket_kind_id = namespace.id(k.id);
            let name = serde_json::json!({ "en": k.name_en, "sv": k.name_sv });
            // `money` is i64 minor units. PgMoney binds straight to the
            // money column type without any text-format detour.
            let price = PgMoney(k.price_ore);
            let kind_name = serde_json::from_value::<HashMap<String, String>>(name.clone())?;
            sqlx::query!(
                "insert into products
                    (id, group_id, kind, name, description, sales_organization,
                     sales_stock, stock_unit, stock_price, max_uses,
                     sales_start, sales_stop, resale_start, resale_stop,
                     been_purchased, tickets_been_released)
                 values ($1, $2, 'ticket', $3, '{}', $4, $7, 'st', 0, 1,
                     $5, $6, $5, $6, false, ($5 < now() and $6 > now()))
                 on conflict (id) do update set
                    name = excluded.name,
                    sales_start = excluded.sales_start,
                    sales_stop = excluded.sales_stop,
                    sales_stock = excluded.sales_stock,
                    resale_start = excluded.resale_start,
                    resale_stop = excluded.resale_stop,
                    been_purchased = false,
                    tickets_been_released = excluded.tickets_been_released",
                ticket_kind_id,
                sales_group_id,
                Json(&name) as _,
                sales_target_id,
                k.purchasing_start,
                k.purchasing_stop,
                k.max_tickets,
            )
            .execute(&ctx.db)
            .await
            .wrap_err_with(|| format!("seed ticket kind {ticket_kind_id}"))?;
            let mut txn = ctx.db.begin().await?;
            save_base_price_addon(
                &mut txn,
                ticket_kind_id,
                &InternationalizedString(kind_name),
                price.0,
                std::slice::from_ref(&tag_id),
                &[price],
            )
            .await
            .map_err(|error| color_eyre::eyre::eyre!("seed base price add-on: {error:?}"))?;
            txn.commit().await?;

            sqlx::query!(
                "insert into product_activity_assignments (activity_id, product_id)
                 values ($1, $2) on conflict do nothing",
                activity_id,
                ticket_kind_id,
            )
            .execute(&ctx.db)
            .await
            .wrap_err("seed ticket kind assignment")?;

            sqlx::query!(
                "insert into product_transfer_groups (product_id, group_id)
                 values ($1, $2) on conflict do nothing",
                ticket_kind_id,
                root_id,
            )
            .execute(&ctx.db)
            .await
            .wrap_err("seed ticket transfer group")?;

            sqlx::query!(
                "insert into product_allowed_groups (product_id, group_id)
                 values ($1, $2) on conflict do nothing",
                ticket_kind_id,
                root_id,
            )
            .execute(&ctx.db)
            .await
            .wrap_err_with(|| format!("seed ticket kind allowed group {ticket_kind_id}"))?;
        }
    }
    Ok(())
}

struct ProductSeed<'a> {
    id: Uuid,
    group_path: &'a str,
    name_en: &'a str,
    name_sv: &'a str,
    description_en: &'a str,
    description_sv: &'a str,
    price_ore: i64,
    bookkeeping_tag_en: &'a str,
    bookkeeping_tag_sv: &'a str,
    alcohol_by_volume: i32,
    stock_unit: &'a str,
    sales_stock: Option<i32>,
}

struct SalesDeviceSeed<'a> {
    id: Uuid,
    name: &'a str,
    /// Activity title to attach the sales device to.
    activity: &'a str,
}

struct PurchaseSeed<'a> {
    id: Uuid,
    product: &'a str,
    sales_device: &'a str,
    transaction_id: Uuid,
    /// RFC 3339 timestamp; also used as the payment time.
    purchased_at: &'a str,
    fee_ore: i64,
}

async fn seed_products(ctx: &ContextWrapper, namespace: SeedNamespace) -> color_eyre::Result<()> {
    for product in data::PRODUCTS {
        let product_id = namespace.id(product.id);
        let product_group_path = namespace.path(product.group_path);
        let product_group_id = group_id(ctx, &product_group_path).await?;
        let (sales_target_id, sales_group_id) = sales_target(ctx, product_group_id).await?;

        let bookkeeping_tag_id = sqlx::query_scalar!(
            "select id from product_tags
         where group_id = $1
           and name->>'en' = $2
           and name->>'sv' = $3",
            sales_group_id,
            product.bookkeeping_tag_en,
            product.bookkeeping_tag_sv,
        )
        .fetch_one(&ctx.db)
        .await
        .wrap_err("lookup product bookkeeping tag")?;

        let name = serde_json::json!({
            "en": product.name_en,
            "sv": product.name_sv,
        });
        let description = serde_json::json!({
            "en": product.description_en,
            "sv": product.description_sv,
        });
        let sales_start = OffsetDateTime::UNIX_EPOCH;
        let sales_stop = dt("3000-01-01T00:00:00Z");
        let resale_at = OffsetDateTime::now_utc();

        sqlx::query!(
            "insert into products (
            id, group_id, kind, name, description, sales_organization,
            sales_stock, stock_real, stock_unit, stock_price, max_uses,
            sales_start, sales_stop, resale_start, resale_stop,
            store_alcohol_by_volume, ui_specialization
         ) values (
            $1, $2, 'normal', $3, $4, $5, $10, 0, $11, 0, 1,
            $6, $7, $8, $8, $9, 'alcohol'
         )
         on conflict (id) do update set
            group_id = excluded.group_id,
            name = excluded.name,
            description = excluded.description,
            sales_organization = excluded.sales_organization,
            sales_stock = excluded.sales_stock,
            stock_real = excluded.stock_real,
            stock_unit = excluded.stock_unit,
            stock_price = excluded.stock_price,
            sales_start = excluded.sales_start,
            sales_stop = excluded.sales_stop,
            resale_start = excluded.resale_start,
            resale_stop = excluded.resale_stop,
            store_alcohol_by_volume = excluded.store_alcohol_by_volume,
            ui_specialization = excluded.ui_specialization",
            product_id,
            product_group_id,
            name,
            description,
            sales_target_id,
            sales_start,
            sales_stop,
            resale_at,
            product.alcohol_by_volume,
            product.sales_stock,
            product.stock_unit,
        )
        .execute(&ctx.db)
        .await
        .wrap_err_with(|| format!("seed product {}", product.name_en))?;

        let mut txn = ctx.db.begin().await?;
        save_base_price_addon(
            &mut txn,
            product_id,
            &InternationalizedString(serde_json::from_value(name)?),
            product.price_ore,
            &[bookkeeping_tag_id],
            &[PgMoney(product.price_ore)],
        )
        .await
        .map_err(|error| color_eyre::eyre::eyre!("seed product price: {error:?}"))?;
        txn.commit().await?;
    }
    Ok(())
}

async fn activity_by_title(
    ctx: &ContextWrapper,
    namespace: SeedNamespace,
    title: &str,
) -> color_eyre::Result<(Uuid, OffsetDateTime)> {
    let root = namespace
        .root_path
        .parse::<PgLTree>()
        .wrap_err("parse namespace root")?;
    let activities = sqlx::query!(
        r#"select distinct activity.id, activity.time_end
           from activities activity
           inner join activity_hosts host on host.activity_id = activity.id
           inner join groups host_group on host_group.id = host.group_id
           where (activity.title->>'en' = $1 or activity.title->>'sv' = $1)
           and host_group.path <@ $2::ltree"#,
        title,
        root,
    )
    .fetch_all(&ctx.db)
    .await?;
    match activities.as_slice() {
        [activity] => Ok((activity.id, activity.time_end)),
        [] => color_eyre::eyre::bail!(
            "no activity matches seeded title {title:?} in namespace {:?}",
            namespace.root_path
        ),
        _ => color_eyre::eyre::bail!(
            "expected one activity matching seeded title {title:?}, found {}",
            activities.len()
        ),
    }
}

async fn seed_sales_devices(
    ctx: &ContextWrapper,
    namespace: SeedNamespace,
) -> color_eyre::Result<()> {
    for device in data::SALES_DEVICES {
        let (activity_id, activity_end) =
            activity_by_title(ctx, namespace, device.activity).await?;
        sqlx::query!(
            "insert into physical_sales_clients (id, name, group_id, activity_id, until)
             values ($1, $2, null, $3, $4)
             on conflict (id) do update set
                name = excluded.name,
                group_id = excluded.group_id,
                activity_id = excluded.activity_id,
                until = excluded.until",
            namespace.id(device.id),
            device.name,
            activity_id,
            activity_end,
        )
        .execute(&ctx.db)
        .await
        .wrap_err_with(|| format!("seed sales device {}", device.name))?;
    }
    Ok(())
}

async fn seed_purchases(ctx: &ContextWrapper, namespace: SeedNamespace) -> color_eyre::Result<()> {
    let transactions_database_url = std::env::var("TRANSACTIONS_DATABASE_URL")
        .wrap_err("`TRANSACTIONS_DATABASE_URL` not set")?;
    let transactions_db = sqlx::PgPool::connect(&transactions_database_url)
        .await
        .wrap_err("connect to transactions database")?;

    let transactions_token =
        std::env::var("TRANSACTIONS_TOKEN").wrap_err("`TRANSACTIONS_TOKEN` not set")?;
    let (client_id, callback_url_v1) = sqlx::query_as::<_, (String, String)>(
        "select client_id, callback_url_v1 from api_tokens where token = $1",
    )
    .bind(&transactions_token)
    .fetch_optional(&transactions_db)
    .await
    .wrap_err("lookup transactions api token")?
    .ok_or_else(|| {
        color_eyre::eyre::eyre!(
            "TRANSACTIONS_TOKEN is not in transactions.api_tokens; load \
             transactions/test-data/auth.sql into the transactions database first"
        )
    })?;

    let mut user_txn = ctx.db.begin().await?;
    sqlx::query!(
        "insert into users (id, name, language) values ($1, $2, $3)
         on conflict (id) do nothing",
        ANONYMOUS_BUYER,
        ctx.encrypt("Anonymous counter sale"),
        ctx.encrypt("en"),
    )
    .execute(&mut user_txn.executor())
    .await?;
    user_txn.commit().await?;

    for purchase in data::PURCHASES {
        let purchase_id = namespace.id(purchase.id);
        let exists = sqlx::query_scalar!(
            "select exists (select 1 from purchases where id = $1) as \"exists!\"",
            purchase_id,
        )
        .fetch_one(&ctx.db)
        .await?;
        if exists {
            continue;
        }

        let sales_devices = sqlx::query!(
            "select id, activity_id from physical_sales_clients where name = $1",
            purchase.sales_device,
        )
        .fetch_all(&ctx.db)
        .await?;
        let sales_device = match sales_devices.as_slice() {
            [device] => device,
            [] => color_eyre::eyre::bail!(
                "no sales device named {:?} found for seeded purchase",
                purchase.sales_device
            ),
            _ => color_eyre::eyre::bail!(
                "expected only one sales device named {:?} in the seed, found {}",
                purchase.sales_device,
                sales_devices.len()
            ),
        };
        let Some(sales_device_activity_id) = sales_device.activity_id else {
            color_eyre::eyre::bail!(
                "seeded sales device {:?} is not tied to an activity",
                purchase.sales_device
            );
        };

        let products = sqlx::query!(
            r#"select product.id, product.group_id, base.price as "price!"
               from products product
               inner join product_base_prices base on base.product_id = product.id
               where product.kind = 'normal'
               and (product.name->>'en' = $1 or product.name->>'sv' = $1)"#,
            purchase.product,
        )
        .fetch_all(&ctx.db)
        .await?;
        let product = match products.as_slice() {
            [product] => product,
            [] => color_eyre::eyre::bail!(
                "no normal product named {:?} found for seeded purchase",
                purchase.product
            ),
            _ => color_eyre::eyre::bail!(
                "expected only one product named {:?} in the seed, found {}",
                purchase.product,
                products.len()
            ),
        };
        let product_id = product.id;
        let price_ore = product.price.0;
        let purchased_at = dt(purchase.purchased_at);
        let timeout_at = purchased_at + time::Duration::minutes(20);
        let transaction_id = namespace.id(purchase.transaction_id);
        let payment_reference = format!("seed-{transaction_id}");

        sqlx::query(
            "insert into transactions
                (id, customer_id, client_id, callback_url_v1, created, payment_reference,
                 paid_at, timeout, provider, total_transaction_fee, callback_identifier)
             values ($1, $2, $3, $4, $5, $6, $5, $7, 'sumup'::provider, $8, $9)
             on conflict (id) do update set
                customer_id = excluded.customer_id,
                client_id = excluded.client_id,
                callback_url_v1 = excluded.callback_url_v1,
                created = excluded.created,
                payment_reference = excluded.payment_reference,
                paid_at = excluded.paid_at,
                timeout = excluded.timeout,
                provider = excluded.provider,
                total_transaction_fee = excluded.total_transaction_fee,
                callback_identifier = excluded.callback_identifier",
        )
        .bind(transaction_id)
        .bind(ANONYMOUS_BUYER)
        .bind(&client_id)
        .bind(&callback_url_v1)
        .bind(purchased_at)
        .bind(&payment_reference)
        .bind(timeout_at)
        .bind(PgMoney(purchase.fee_ore))
        .bind(Uuid::nil())
        .execute(&transactions_db)
        .await
        .wrap_err_with(|| format!("seed payment transaction {transaction_id}"))?;

        sqlx::query("delete from transaction_wares where transaction_id = $1")
            .bind(transaction_id)
            .execute(&transactions_db)
            .await
            .wrap_err("clear seeded transaction wares")?;
        sqlx::query(
            "insert into transaction_wares
                (idx, transaction_id, name, amount, currency, tax)
             values (0, $1, $2, $3, 'SEK', 1.0::double precision)",
        )
        .bind(transaction_id)
        .bind(purchase.product)
        .bind(PgMoney(price_ore))
        .execute(&transactions_db)
        .await
        .wrap_err("seed transaction ware")?;

        let mut txn = ctx.db.begin().await?;
        let inserted = sqlx::query_scalar!(
            "insert into purchases
                (id, product_id, purchaser_id, owner_id, paid_price, activity_id, purchased_at)
             values ($1, $2, $3, $3, $4, $6, $5)
             on conflict (id) do nothing
             returning id",
            purchase_id,
            product_id,
            ANONYMOUS_BUYER,
            PgMoney(price_ore),
            purchased_at,
            sales_device_activity_id,
        )
        .fetch_optional(&mut txn.executor())
        .await?;
        if inserted.is_none() {
            txn.rollback().await?;
            continue;
        }

        sqlx::query!(
            "insert into physical_sales
                (transaction_id, sales_device_id, buyer_id, total, created_at)
             values ($1, $2, $3, $4, $5)",
            transaction_id,
            sales_device.id,
            ANONYMOUS_BUYER,
            PgMoney(price_ore),
            purchased_at,
        )
        .execute(&mut txn.executor())
        .await?;

        sqlx::query!(
            "insert into purchase_transactions
                (purchase_id, seller_id, buyer_id, completed_at, transaction_id)
             values ($1, null, $2, $3, $4)",
            purchase_id,
            ANONYMOUS_BUYER,
            purchased_at,
            transaction_id,
        )
        .execute(&mut txn.executor())
        .await?;

        sqlx::query!(
            r#"insert into purchased_product_addons
                (addon_id, purchase_id, selected_options, selected_options_prices, selected_text)
             select addon.id, $1, '{0}'::integer[], array[$2::money], ''::bytea
             from product_addons addon
             where addon.set_id = $3 and addon.is_base_price"#,
            purchase_id,
            PgMoney(price_ore),
            product_id,
        )
        .execute(&mut txn.executor())
        .await?;

        let claimed = sqlx::query!(
            "update products
             set sales_stock = sales_stock - 1, been_purchased = true
             where id = $1 and (sales_stock is null or sales_stock > 0)",
            product_id,
        )
        .execute(&mut txn.executor())
        .await?;
        if claimed.rows_affected() != 1 {
            color_eyre::eyre::bail!("seeded purchase product {:?} is sold out", purchase.product);
        }

        let sale_transaction_id = Uuid::from_u128(
            sales_device_activity_id.as_u128() ^ 0x41_55_54_4f_53_41_4c_45_5f_5f_5f_5f_5f_5f_5f_5f,
        );
        let sale_record_id = Uuid::from_u128(
            purchase_id.as_u128() ^ 0x53_41_4c_45_5f_52_45_43_4f_52_44_5f_5f_5f_5f_5f,
        );
        sqlx::query!(
            "insert into stock_transactions (id, name, group_id, activity_id, time)
             values ($1, $2, $3, $4, $5)
             on conflict (id) do nothing",
            sale_transaction_id,
            serde_json::json!({ "en": "Automatic sales", "sv": "Automatisk försäljning" }),
            product.group_id,
            sales_device_activity_id,
            purchased_at,
        )
        .execute(&mut txn.executor())
        .await?;
        sqlx::query!(
            "insert into stock_transaction_records (id, transaction_id, product_id, amount, kind)
             values ($1, $2, $3, 1::numeric, 'sales'::stock_record_kind)",
            sale_record_id,
            sale_transaction_id,
            product_id,
        )
        .execute(&mut txn.executor())
        .await?;

        txn.commit().await?;
    }
    Ok(())
}

struct MovementSeed<'a> {
    id: Uuid,
    name: &'a str,
    inventory_records: &'a [InventoryRecordSeed<'a>],
    activity: Option<&'a str>,
    group_path: &'a str,
}

struct InventoryRecordSeed<'a> {
    id: Uuid,
    name: &'a str,
    amount: f64,
    kind: &'a str,
}

async fn seed_movements(ctx: &ContextWrapper, namespace: SeedNamespace) -> color_eyre::Result<()> {
    for movement in data::MOVEMENTS {
        let group_path = namespace.path(movement.group_path);
        let group_id = group_id(ctx, &group_path).await?;

        let mut txn = ctx.db.begin().await?;

        let activity_id = if let Some(activity_title) = movement.activity {
            let matches = sqlx::query_scalar!(
                "select activity.id
                 from activities activity
                 inner join activity_hosts host on host.activity_id = activity.id
                 inner join groups host_group on host_group.id = host.group_id
                 inner join groups movement_group on movement_group.id = $2
                 where (activity.title->>'en' = $1 or activity.title->>'sv' = $1)
                   and host_group.path @> movement_group.path",
                activity_title,
                group_id,
            )
            .fetch_all(&mut txn.executor())
            .await?;

            match matches.as_slice() {
                [activity_id] => Some(*activity_id),
                [] => color_eyre::eyre::bail!(
                    "no activity matches seeded movement activity title {activity_title:?}"
                ),
                _ => color_eyre::eyre::bail!(
                    "expected one activity matching seeded movement activity title \
                     {activity_title:?}, found {}",
                    matches.len()
                ),
            }
        } else {
            None
        };

        let name = serde_json::json!({
            "en": movement.name,
            "sv": movement.name,
        });

        // A seeded movement ID is stable, so skip an existing movement to avoid
        // applying its stock effects a second time when the seed is rerun.
        let inserted_id = sqlx::query_scalar!(
            "insert into stock_transactions (id, name, group_id, activity_id)
             values ($1, $2, $3, $4)
             on conflict (id) do nothing
             returning id",
            movement.id,
            name,
            group_id,
            activity_id,
        )
        .fetch_optional(&mut txn.executor())
        .await?;

        if inserted_id.is_none() {
            txn.rollback().await?;
            continue;
        }

        for record in movement.inventory_records {
            let product_ids = sqlx::query_scalar!(
                "select id from products
                 where group_id = $1
                   and (name->>'en' = $2 or name->>'sv' = $2)",
                group_id,
                record.name,
            )
            .fetch_all(&mut txn.executor())
            .await?;

            let product_id = match product_ids.as_slice() {
                [product_id] => *product_id,
                [] => color_eyre::eyre::bail!(
                    "no product named {:?} found in seeded movement group {:?}",
                    record.name,
                    group_path
                ),
                _ => color_eyre::eyre::bail!(
                    "expected only one product named {:?} in the seed, found {}",
                    record.name,
                    product_ids.len()
                ),
            };

            match record.kind {
                "purchase" | "refund" | "sales" | "sales-refund" | "take-out" | "put-back"
                | "balance" | "inventory" => {}
                other => color_eyre::eyre::bail!(
                    "unknown stock record kind {other:?} for product {:?}",
                    record.name
                ),
            }

            sqlx::query!(
                "insert into stock_transaction_records
                    (id, transaction_id, product_id, amount, kind)
                 values ($1, $2, $3, $4::text::numeric, $5::text::stock_record_kind)",
                record.id,
                movement.id,
                product_id,
                format!("{:.6}", record.amount),
                record.kind,
            )
            .execute(&mut txn.executor())
            .await?;

            apply_seed_stock_record(&mut txn, product_id, record.amount, record.kind).await?;
        }

        txn.commit().await?;
    }

    Ok(())
}

async fn apply_seed_stock_record(
    txn: &mut bin_common::Transaction<'_>,
    product_id: Uuid,
    amount: f64,
    kind: &str,
) -> color_eyre::Result<()> {
    // Match the admin endpoint: records can be fractional, but stock totals are integers.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "matches the admin stock endpoint's integer stock adjustment"
    )]
    let amount = amount.round() as i32;

    match kind {
        "purchase" | "put-back" => {
            sqlx::query!(
                "update products set stock_real = stock_real + $2 where id = $1",
                product_id,
                amount,
            )
            .execute(&mut txn.executor())
            .await?;
        }
        "refund" | "take-out" => {
            sqlx::query!(
                "update products set stock_real = stock_real - $2 where id = $1",
                product_id,
                amount,
            )
            .execute(&mut txn.executor())
            .await?;
        }
        "sales" => {
            sqlx::query!(
                "update products set sales_stock = sales_stock - $2
                 where id = $1 and sales_stock is not null",
                product_id,
                amount,
            )
            .execute(&mut txn.executor())
            .await?;
        }
        "sales-refund" => {
            sqlx::query!(
                "update products set sales_stock = sales_stock + $2
                 where id = $1 and sales_stock is not null",
                product_id,
                amount,
            )
            .execute(&mut txn.executor())
            .await?;
        }
        "inventory" => {
            sqlx::query!(
                "update products set stock_real = stock_real + $2 where id = $1",
                product_id,
                amount,
            )
            .execute(&mut txn.executor())
            .await?;
        }
        "balance" => {} // This kind does not change a stock total.
        other => color_eyre::eyre::bail!("unknown stock record kind {other:?}"),
    }

    Ok(())
}

async fn seed(ctx: &ContextWrapper, override_prod: bool) -> color_eyre::Result<()> {
    seed_image(ctx).await?;
    if ctx.debug.enabled || override_prod {
        seed_group_namespace(ctx, MAIN_NAMESPACE).await?;
    }
    seed_group_namespace(ctx, EXTERNAL_VALIDATION_NAMESPACE).await?;
    seed_users(ctx).await?;
    if ctx.debug.enabled || override_prod {
        seed_activities(ctx, MAIN_NAMESPACE).await?;
        seed_sales_devices(ctx, MAIN_NAMESPACE).await?;
        seed_products(ctx, MAIN_NAMESPACE).await?;
        // Movements first so seeded sales can append to the activity's automatic movement.
        seed_movements(ctx, MAIN_NAMESPACE).await?;
        seed_purchases(ctx, MAIN_NAMESPACE).await?;
    }
    seed_activities(ctx, EXTERNAL_VALIDATION_NAMESPACE).await?;
    Ok(())
}

#[tokio::main]
async fn main() -> color_eyre::Result<()> {
    color_eyre::install()?;
    tracing_subscriber::fmt().init();
    let ctx = Arc::new(Context::new(None, false).await?);
    let mut override_prod = false;
    let help = "usage: seed-dev [FLAGS]
Flags:
    --override-production : override groups and activities under the tlth tree";
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--override-production" => override_prod = true,
            "--help" => {
                println!("{help}");
                return Ok(());
            }
            _ => {
                println!("Unknown argument.\n\n{help}");
                return Ok(());
            }
        }
    }
    seed(&ctx, override_prod).await?;
    tracing::info!("seed-dev: done");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{EXTERNAL_VALIDATION_NAMESPACE, MAIN_NAMESPACE};
    use uuid::Uuid;

    #[test]
    fn external_validation_namespace_is_isolated() {
        assert_eq!(MAIN_NAMESPACE.path("tlth.e"), "tlth.e");
        assert_eq!(
            EXTERNAL_VALIDATION_NAMESPACE.path("tlth.e"),
            "testing_tlth.e"
        );

        let fixture_id = Uuid::from_u128(10);
        assert_eq!(MAIN_NAMESPACE.id(fixture_id), fixture_id);
        assert_ne!(EXTERNAL_VALIDATION_NAMESPACE.id(fixture_id), fixture_id);
    }
}
