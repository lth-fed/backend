# loadtesting

Simulates a ticket release against a real Minilith + fed-auth: it builds the
scenario, logs in real test-provider accounts, queues them, buys free tickets and
verifies afterwards that no unit was lost.

You should probably increase the open file max using `ulimit -n 10000` in each
terminal you start things in.

## What a run does

1. **Builds the scenario over the admin API** (`--admin-token`):
   - uploads a 1x1 PNG through `/v0/admin/upload-image` (the S3 POST policy, no
     S3 credentials needed),
   - creates a throwaway group `<--group-path>.loadtest_<hex>`,
   - creates a hidden activity and converts its base ticket (`activity_visibility`)
     into a real `ticket`,
   - creates `--kinds` extra ticket kinds. The base ticket and every extra kind
     get the same `sales_start` and the same `sales_stock`, so Minilith releases
     them as **one release group**: the extra kinds are drawn first and their
     leftovers are pushed down into the base ticket's queue.
2. **Logs in `--clients` accounts** through the dev test provider and adds each one
   as a member of the scenario group through
   `PUT /v0/admin/groups/{group}/members/{id}` (32 at a time), then re-reads the
   member list to verify them all.
3. Clients are spread round-robin over the base ticket and the extra kinds, and
   each one queues at `sales_start - 10 min` (or immediately if that has passed).
4. `--cancel-percent` of the clients give their **reservation** back with
   `DELETE /v1/queue` after a short delay; the freed unit is promoted to the next
   queuer. Everyone else buys the *granted* product with the free provider — after
   a push-down that is the base ticket, not the kind they queued for.
5. Reads the database back (only step that touches it, skipped when
   `DATABASE_URL` is unset): per product, `sales_stock + live reservations +
   purchases` must still equal the stock the run started with, and no product may
   end up with negative stock.

Minilith claims due release groups in its runtime loop once a minute at `xx:58`,
so `--release-in` is rounded **up** to the next `:58` tick (at most a minute past
the value you gave). That makes the release fire immediately after `sales_start`
instead of a minute late.

## Usage

```sh
# Dev: fed-auth is unreachable, so the User extractor accepts the raw bearer value
# as the user id. `email:tlth@example.org` is the seeded admin of `tlth`.
ulimit -n 10000
cargo run -p loadtesting -- \
  --group-path tlth \
  --admin-token 'email:tlth@example.org' \
  --clients 1001 \
  --kinds 2 \
  --stock-per-kind 300 \
  --release-in 300 \
  --cancel-percent 10
```

Point `--api-url` at the TLS port (`https://localhost:8050/`) and `--auth-url` at
fed-auth (`https://localhost:8051/`). `DATABASE_URL` (the `fed` database) is
optional and only used by the final invariant check.
Nothing takes a `/v0` or `/v1` suffix — the tool adds the version prefix itself.

The run prints the group, the activity and every product it created; they are not
cleaned up, so you can inspect a failed run (delete the activity and the group
from the admin UI afterwards).

## Tuning the scenarios

| flag | effect |
| --- | --- |
| `--kinds` | extra ticket kinds beside the base ticket (0 = base ticket only) |
| `--stock-per-kind` | stock of each kind; total stock = `(kinds + 1) * stock` |
| `--cancel-percent` | share of clients that give their reservation back |
| `--release-in` | lead time until `sales_start`, rounded up to the `:58` tick |

Run with `--clients` well above the total stock to fill the reservation queues,
or below it to test an undersubscribed release.
