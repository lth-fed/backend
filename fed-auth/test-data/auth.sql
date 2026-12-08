-- Local development data for fed-auth. Import with `./import.sh auth.sql`.
--
-- The token key matches `FED_AUTH_ADMIN_TOKEN` in `minilith/.env[.example]`. A key created with
-- it gets `api_keys.client_id`, which becomes the `aud` of the API key's access tokens, so it must
-- be `teknologappen`: the audience minilith verifies (`JwkContext::<AuthUrl>` in
-- `minilith/src/lib.rs`). Never import this file anywhere but a development database.
insert into admin_tokens (key, client_id, name)
values ('00000000-0000-0000-0000-000000000001', 'teknologappen', 'minilith')
on conflict (key) do update set
    client_id = excluded.client_id,
    name = excluded.name;
