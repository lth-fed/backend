-- Add-ons are owned by one kind of owner: tickets use the add-ons of the activity they are
-- assigned to, while every other product uses its own add-ons. Remove links that do not fit.
delete from product_addon_links link
using products product, product_addons addon, product_addon_sets sets
where link.product_id = product.id
and link.addon_id = addon.id
and addon.set_id = sets.id
and (
    (product.kind <> 'ticket' and sets.activity_id is not null)
    or (
        product.kind = 'ticket'
        and sets.activity_id is not null
        and not exists (
            select 1 from product_activity_assignments assignment
            where assignment.product_id = product.id
            and assignment.activity_id = sets.activity_id
        )
    )
    or (
        product.kind = 'ticket'
        and sets.product_id is not null
        and not addon.is_base_price
    )
);
