-- Clearer stock record kind names: `refund` is a supplier return (not a customer refund),
-- `balance` is a loss, `inventory` is a stocktake, `sales`/`sales-refund` only reconcile activity
-- sales (`sold`/`sold-refund`).

drop view product_stock_levels;
drop view stock_record_deltas;

alter type stock_record_kind rename to stock_record_kind_old;
create type stock_record_kind as enum (
    'purchase', 'supplier-return',
    'sold', 'sold-refund',
    'take-out', 'put-back',
    'loss',
    'stocktake'
);
alter table stock_transaction_records alter column kind type stock_record_kind using (
    case kind::text
        when 'refund' then 'supplier-return'
        when 'sales' then 'sold'
        when 'sales-refund' then 'sold-refund'
        when 'balance' then 'loss'
        when 'inventory' then 'stocktake'
        else kind::text
    end
)::stock_record_kind;
drop type stock_record_kind_old;

create or replace view stock_record_deltas as
select
    record.id,
    record.transaction_id,
    record.product_id,
    record.kind,
    record.amount,
    case record.kind
        when 'purchase' then record.amount
        when 'put-back' then record.amount
        when 'stocktake' then record.amount
        when 'supplier-return' then -record.amount
        when 'take-out' then -record.amount
        when 'loss' then -record.amount
        else 0
    end::numeric as delta
from stock_transaction_records record;

create view product_stock_levels as
select product_id, sum(delta) as stock_real
from stock_record_deltas
group by product_id;
