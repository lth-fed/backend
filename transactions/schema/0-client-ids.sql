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

    -- for receipts
    name text not null,
    email text not null,
    address text not null,
    organization_number text not null,
    svg_icon text
);
