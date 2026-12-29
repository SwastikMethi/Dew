-- For an empty disposable local PostgreSQL cluster only. No encryption.
create table auth.sessions(id uuid primary key, user_id uuid, not_after timestamptz);
create schema vault;
create table vault.secrets(id uuid primary key default gen_random_uuid(), secret text not null);
create view vault.decrypted_secrets as select id, secret, secret as decrypted_secret from vault.secrets;
create function vault.create_secret(text) returns uuid language sql as $$
    insert into vault.secrets(secret) values ($1) returning id
$$;
create function vault.update_secret(uuid,text) returns void language sql as $$
    update vault.secrets set secret=$2 where id=$1
$$;
