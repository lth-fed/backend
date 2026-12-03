-- Dietary preferences: the user's saved preferences (encrypted) and the add-on the apps fill from
-- them. Add-on text is encrypted from now on.

alter table "public"."users" add column "dietary_preferences" bytea;

-- Add-on text becomes encrypted bytes. The key lives in the service, not the database, so the
-- existing text is moved to `selected_text_plaintext` here and encrypted by minilith on startup
-- (`runtime::encrypt_plaintext_addon_texts`). Empty text stays empty bytes.
alter table "public"."purchased_product_addons" add column "selected_text_plaintext" text;
update "public"."purchased_product_addons" set "selected_text_plaintext" = "selected_text"
    where "selected_text" <> '';
alter table "public"."purchased_product_addons" alter column "selected_text" set data type bytea
    using ''::bytea;

alter table "public"."product_reservation_addons" add column "selected_text_plaintext" text;
update "public"."product_reservation_addons" set "selected_text_plaintext" = "selected_text"
    where "selected_text" <> '';
alter table "public"."product_reservation_addons" alter column "selected_text" set data type bytea
    using ''::bytea;

alter table "public"."physical_sale_item_addons" add column "selected_text_plaintext" text;
update "public"."physical_sale_item_addons" set "selected_text_plaintext" = "selected_text"
    where "selected_text" <> '';
alter table "public"."physical_sale_item_addons" alter column "selected_text" set data type bytea
    using ''::bytea;

alter table "public"."product_addons" add column "is_dietary_preferences" boolean not null default false;

-- The admin frontend's "Add dietary preferences" add-on was recognised by its name until now; flag
-- the existing ones (the first per set, should a set have several).
update "public"."product_addons" set "is_dietary_preferences" = true
where "id" in (
    select distinct on ("set_id") "id" from "public"."product_addons"
    where "has_text_field" and not "is_base_price"
        and lower(trim("name"->>'sv')) = 'matpreferens'
        and lower(trim("name"->>'en')) = 'dietary preferences'
    order by "set_id", "idx"
);

CREATE UNIQUE INDEX product_addons_one_dietary_per_set ON public.product_addons USING btree (set_id) WHERE is_dietary_preferences;

alter table "public"."product_addons" add constraint "dietary_preferences_is_free_text" CHECK (((NOT is_dietary_preferences) OR (has_text_field AND (NOT is_base_price)))) not valid;

alter table "public"."product_addons" validate constraint "dietary_preferences_is_free_text";
