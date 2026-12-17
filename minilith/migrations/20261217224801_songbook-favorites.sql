create table "public"."songbook_favorites" (
    "user_id" text not null,
    "song_id" text not null
);


CREATE UNIQUE INDEX songbook_favorites_pkey ON public.songbook_favorites USING btree (user_id, song_id);

alter table "public"."songbook_favorites" add constraint "songbook_favorites_pkey" PRIMARY KEY using index "songbook_favorites_pkey";

alter table "public"."songbook_favorites" add constraint "songbook_favorites_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "public"."users"("id") ON DELETE CASCADE NOT VALID;

alter table "public"."songbook_favorites" validate constraint "songbook_favorites_user_id_fkey";


