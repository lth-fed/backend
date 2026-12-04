create table "public"."group_links" (
    "id" uuid not null default uuidv4(),
    "group_id" uuid not null,
    "idx" integer not null,
    "name" jsonb not null,
    "link" text not null
);


CREATE INDEX group_links_group ON public.group_links USING btree (group_id);

CREATE UNIQUE INDEX group_links_group_id_idx_key ON public.group_links USING btree (group_id, idx);

CREATE UNIQUE INDEX group_links_pkey ON public.group_links USING btree (id);

alter table "public"."group_links" add constraint "group_links_pkey" PRIMARY KEY using index "group_links_pkey";

alter table "public"."group_links" add constraint "group_links_group_id_fkey" FOREIGN KEY ("group_id") REFERENCES "public"."groups"("id") ON DELETE CASCADE NOT VALID;

alter table "public"."group_links" validate constraint "group_links_group_id_fkey";

alter table "public"."group_links" add constraint "group_links_group_id_idx_key" UNIQUE using index "group_links_group_id_idx_key";


