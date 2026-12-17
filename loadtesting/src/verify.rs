//! Post-run invariants, read straight from the database.
//!
//! A product's units are always in exactly one of three places: unsold
//! (`sales_stock`), held by a live reservation, or bought (`purchases`). The
//! release, the push-down of leftovers into the base ticket and every
//! cancellation move units between those three, so their sum must still be the
//! stock the run started with.

use sqlx::PgPool;

use crate::error::{Result, ResultContext as _};
use crate::scenario::Scenario;

#[derive(Debug)]
struct KindReport {
    label: String,
    initial_stock: i64,
    stock: i64,
    reserved: i64,
    purchased: i64,
    queuers: i64,
}

impl KindReport {
    fn accounted(&self) -> i64 {
        self.stock + self.reserved + self.purchased
    }
}

pub async fn check(db: &PgPool, scenario: &Scenario) -> Result<bool> {
    let mut reports = Vec::with_capacity(scenario.kinds.len());
    for kind in &scenario.kinds {
        let stock = scalar(
            db,
            "select coalesce(sales_stock, 0)::bigint from products where id = $1",
            kind.product_id,
            "read leftover stock",
        )
        .await?;
        let reserved = scalar(
            db,
            "select count(*) from product_reservations where product_id = $1",
            kind.product_id,
            "count reservations",
        )
        .await?;
        let purchased = scalar(
            db,
            "select count(*) from purchases where product_id = $1",
            kind.product_id,
            "count purchases",
        )
        .await?;
        let queuers = scalar(
            db,
            "select count(*) from product_reservation_queuers
             where product_id = $1 or original_product_id = $1",
            kind.product_id,
            "count queuers",
        )
        .await?;
        reports.push(KindReport {
            label: kind.label.clone(),
            initial_stock: i64::from(kind.initial_stock),
            stock,
            reserved,
            purchased,
            queuers,
        });
    }

    println!(
        "\n{:<8} {:>8} {:>9} {:>8} {:>9} {:>8}",
        "kind", "initial", "leftover", "reserved", "purchased", "queuers"
    );
    for report in &reports {
        println!(
            "{:<8} {:>8} {:>9} {:>8} {:>9} {:>8}",
            report.label,
            report.initial_stock,
            report.stock,
            report.reserved,
            report.purchased,
            report.queuers
        );
    }

    let mut ok = true;
    for report in &reports {
        if report.stock < 0 {
            println!(
                "\nFAIL: {} oversold, sales_stock is {}",
                report.label, report.stock
            );
            ok = false;
        }
        if report.accounted() != report.initial_stock {
            println!(
                "\nFAIL: {} accounts for {} of {} units",
                report.label,
                report.accounted(),
                report.initial_stock
            );
            ok = false;
        }
    }
    let total_purchased: i64 = reports.iter().map(|report| report.purchased).sum();
    let total_stock: i64 = reports.iter().map(|report| report.initial_stock).sum();
    println!(
        "\ntotal: {} purchased, {} queued, {} units in the scenario",
        total_purchased,
        reports.iter().map(|report| report.queuers).sum::<i64>(),
        total_stock
    );
    if total_purchased != total_stock {
        println!(
            "note: {total_purchased} of {total_stock} units were sold; run more clients to sell out"
        );
    }
    Ok(ok)
}

async fn scalar(db: &PgPool, query: &str, product_id: uuid::Uuid, context: &str) -> Result<i64> {
    sqlx::query_scalar::<_, i64>(query)
        .bind(product_id)
        .fetch_one(db)
        .await
        .context(context)
}
