-- Free-form hint for the admin UI (e.g. "" or "alcohol"); the backend only stores it.
alter table "public"."products" add column "ui_specialization" text not null default '';
