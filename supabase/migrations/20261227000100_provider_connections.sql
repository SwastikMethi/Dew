-- Requires Supabase Vault. Only the authenticated RPC can change a connection.
create schema if not exists dew_private;
revoke all on schema dew_private from public, anon, authenticated;

create table public.provider_connections (
    owner_id uuid not null references auth.users(id) on delete cascade,
    provider text not null check (provider in ('openai','anthropic','gemini','openrouter','deepseek','vercel','openai-compatible')),
    destination text not null check (length(destination) between 1 and 512),
    model text not null check (length(model) between 1 and 160),
    revision uuid not null default gen_random_uuid(),
    primary key (owner_id, provider)
);
alter table public.provider_connections enable row level security;
revoke all on public.provider_connections from public, anon, authenticated;
grant select on public.provider_connections to authenticated;
create policy read_own_connections on public.provider_connections for select to authenticated
    using (owner_id = (select auth.uid()) and (select auth.jwt()->>'is_anonymous') = 'false');

create table dew_private.connection_keys (
    owner_id uuid not null,
    provider text not null,
    secret_id uuid not null unique,
    primary key (owner_id, provider),
    foreign key (owner_id, provider) references public.provider_connections on delete cascade
);
revoke all on dew_private.connection_keys from public, anon, authenticated;
alter table dew_private.connection_keys enable row level security;

create function dew_private.remove_key() returns trigger
language plpgsql security definer set search_path = '' as $$
begin
    delete from vault.secrets where id = old.secret_id;
    return old;
end;
$$;
revoke all on function dew_private.remove_key() from public, anon, authenticated;
create trigger remove_connection_key after delete on dew_private.connection_keys
    for each row execute function dew_private.remove_key();

create function public.dew_connection(op text, vendor text, endpoint text,
    chosen_model text default null, api_key text default null, expected uuid default null)
returns jsonb language plpgsql security definer set search_path = '' as $$
declare
    uid uuid := auth.uid();
    row_data public.provider_connections;
    secret uuid;
    restored text;
begin
    if uid is null or (auth.jwt()->>'is_anonymous') is distinct from 'false'
       or not exists (select 1 from auth.sessions s where s.user_id=uid
           and s.id=(auth.jwt()->>'session_id')::uuid and (s.not_after is null or s.not_after>now())) then
        raise exception 'Sign in again';
    end if;
    if op in ('restore','save','remove') and not exists (
        select 1 from jsonb_array_elements(auth.jwt()->'amr') method
        where method->>'method'='otp'
          and to_timestamp((method->>'timestamp')::double precision) between now()-interval '5 minutes' and now()
    ) then raise exception 'Verify by email again'; end if;
    select * into row_data from public.provider_connections c
        where c.owner_id=uid and c.provider=vendor for update;
    if row_data.revision is distinct from expected or
       (row_data.revision is not null and row_data.destination is distinct from endpoint) then
        raise exception 'Connection changed';
    end if;
    select k.secret_id into secret from dew_private.connection_keys k where k.owner_id=uid and k.provider=vendor;
    if op='save' and length(api_key) between 1 and 4096 then
        if secret is null then
            insert into public.provider_connections(owner_id,provider,destination,model)
                values(uid,vendor,endpoint,chosen_model) returning * into row_data;
            insert into dew_private.connection_keys values(uid,vendor,vault.create_secret(api_key));
        else
            perform vault.update_secret(secret,api_key);
            update public.provider_connections c set model=chosen_model,revision=gen_random_uuid()
                where c.owner_id=uid and c.provider=vendor returning * into row_data;
        end if;
    elsif secret is null then raise exception 'Connection not found';
    elsif op='remove' then
        delete from public.provider_connections c where c.owner_id=uid and c.provider=vendor;
        return '{}'::jsonb;
    elsif op='restore' then
        select decrypted_secret into strict restored from vault.decrypted_secrets where id=secret;
    elsif op is distinct from 'check' then raise exception 'Invalid request';
    end if;
    return jsonb_build_object('revision',row_data.revision,'key',restored);
end;
$$;
revoke all on function public.dew_connection(text,text,text,text,text,uuid) from public, anon;
grant execute on function public.dew_connection(text,text,text,text,text,uuid) to authenticated;
