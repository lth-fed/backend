alter table "public"."product_reservations" add column "activity_id" uuid;

alter table "public"."product_reservations" add constraint "product_reservations_activity_id_fkey" FOREIGN KEY ("activity_id") REFERENCES "public"."activities"("id") NOT VALID;

alter table "public"."product_reservations" validate constraint "product_reservations_activity_id_fkey";


