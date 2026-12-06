create table client_ids (
    client_id text primary key,

    swish_cert text not null,
    swish_key text not null,
    swish_number text not null,
    swish_payment_fee_fixed money not null,
    swish_payment_fee_fraction double precision not null,
    swish_payment_fee_max money not null,
    swish_refund_fee money not null,

    -- SumUp card payments. Both are null when the client has no SumUp merchant.
    sumup_api_key text,
    sumup_merchant_code text,
    -- Fraction of the amount charged as our transaction fee, e.g. 0.015 for 1.5 %.
    sumup_online_fee_fraction double precision not null default 0.0149,
    sumup_physical_fee_fraction double precision not null default 0.0079,

    -- for receipts
    name text not null,
    email text not null,
    address text not null,
    organization_number text not null,
    svg_icon text
);
create table api_tokens (
    token text primary key,
    client_id text not null references client_ids(client_id),
    callback_url_v1 text not null
);
create type provider as enum (
    'swish',
    -- legacy: Stripe support has been removed, this value is only read for historical rows
    'stripe',
    'free',
    'sumup'
);
-- for swish all these uuids are to be formatted as uppercase "simple"
-- this datamodel is Swish-first. Stripe will not be used nearly as often and also Swish has a way
-- nicer API. For example, swish uses UUIDs for IDs, while stripe uses text. I want the downstream
-- clients of `transactions` to get UUIDs and not some random text.
create table transactions (
    -- instructionUUID in swish
    id uuid primary key,
    -- used for stripe saving card details
    customer_id text,
    client_id text not null references client_ids(client_id),
    callback_url_v1 text not null,
    created timestamptz not null default now(),
    -- signifies if this is paid (if it's paid we'll have a payment reference!)
    -- stripe: it's the stripe checkout ID
    -- swish: the payment_reference we get
    payment_reference text,
    paid_at timestamptz,
    timeout timestamptz not null,
    -- for refund
    provider provider not null,

    -- to be added once a transaction is started & incremented once a refund is submitted
    total_transaction_fee money not null,
    total_transaction_fee_currency text not null default 'SEK'
        check (total_transaction_fee_currency = 'SEK'),

    -- our_reference uuid not null, -- this is not necessary as we have the iid
    -- used to verify that the callbacks from e.g. Swish are actually from them
    callback_identifier uuid not null,

    -- SumUp checkout id, used to deactivate it on timeout and to look up reader checkouts
    sumup_checkout_id text,
    -- set when the checkout was started on a physical reader
    sumup_reader_id text,
    -- SumUp's client transaction id for reader checkouts. The reader checkout resource is
    -- ephemeral, so this is how we find out whether a vanished checkout was actually paid.
    sumup_client_transaction_id text,

    -- set instead of deleting rows, so clients can tell "not created yet" from "cancelled"
    cancelled_at timestamptz,
    refund_reference text,
    refund_id uuid,
    refund_at timestamptz,
    -- used to verify that the callbacks from e.g. Swish are actually from them
    refund_callback_identifier uuid
);
create index transactions_timeout on transactions using btree (timeout);
create table transaction_wares (
    idx integer not null,
    transaction_id uuid not null references transactions(id) on delete cascade,

    name text not null,
    -- incl. tax
    amount money not null,
    currency text not null default 'SEK'
        check (currency = 'SEK'),
    -- e.g. 1.25 for 25% moms in Sweden.
    -- on receipts, round to closet öre
    -- for e.g. E-sektionen this will be 1, since we pay moms when buying stuff, not selling tickets
    tax double precision not null check (tax >= 1.0),

    primary key (idx, transaction_id)
);
create index transaction_wares_transaction_id on transaction_wares using hash (transaction_id);
