-- Physical stock is derived from `product_stock_levels`; `products.stock_real` was the cached
-- column that could drift.

alter table products drop column stock_real;

drop index stock_transaction_records_by_product;
create index stock_transaction_records_by_product
    on stock_transaction_records using btree (product_id);

create view stock_record_deltas as
select
    record.id,
    record.transaction_id,
    record.product_id,
    record.kind,
    record.amount,
    case record.kind
        when 'purchase' then record.amount
        when 'put-back' then record.amount
        when 'inventory' then record.amount
        when 'refund' then -record.amount
        when 'take-out' then -record.amount
        when 'balance' then -record.amount
        else 0
    end::numeric as delta
from stock_transaction_records record;

create view product_stock_levels as
select product_id, sum(delta) as stock_real
from stock_record_deltas
group by product_id;
