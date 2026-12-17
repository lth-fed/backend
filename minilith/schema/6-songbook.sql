-- The songs a user starred in the apps' songbooks. `song_id` is the apps' own opaque identifier
-- (which songbook and song it points at is none of our business).
create table songbook_favorites (
    user_id text not null references users(id) on delete cascade,
    song_id text not null,
    primary key (user_id, song_id)
);
