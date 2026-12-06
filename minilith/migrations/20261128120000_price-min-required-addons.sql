-- `price_min` becomes what a product costs at the least: its base price plus the cheapest option
-- of every required add-on without a text field. It was the base price alone. `price_max` is
-- unchanged. Same columns, so the view is replaced in place.
create or replace view product_price_ranges as
with pickable as (
    select link.product_id, addon.id, addon.required, addon.has_text_field
    from product_addon_links link
    inner join product_addons addon
        on addon.id = link.addon_id and not addon.is_base_price
    inner join products product on product.id = link.product_id
    where addon.set_id in (
        product.id,
        (select assignment.activity_id from product_activity_assignments assignment
            where assignment.product_id = product.id
            order by assignment.activity_id limit 1)
    )
)
select
    product.id as product_id,
    base.price + coalesce((
        select sum((select min(option.price)
            from product_addon_options option
            where option.product_addon_id = addon.id))
        from pickable addon
        where addon.product_id = product.id
        and addon.required and not addon.has_text_field
    ), '0'::money) as price_min,
    base.price + coalesce((
        select sum((select max(option.price)
            from product_addon_options option
            where option.product_addon_id = addon.id))
        from pickable addon
        where addon.product_id = product.id
    ), '0'::money) as price_max
from products product
inner join product_base_prices base on base.product_id = product.id;
