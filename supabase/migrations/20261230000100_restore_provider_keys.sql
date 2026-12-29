-- Avoid the secret column on vault.decrypted_secrets.
create or replace function public.dew_connection(op text, vendor text, endpoint text,
    chosen_model text default null, api_key text default null, expected uuid default null)
returns jsonb language plpgsql security definer set search_path = '' as $$
declare
    uid uuid := auth.uid();
    row_data public.provider_connections;
    v_secret_id uuid;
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
    select k.secret_id into v_secret_id from dew_private.connection_keys k where k.owner_id=uid and k.provider=vendor;
    if op='save' and length(api_key) between 1 and 4096 then
        if v_secret_id is null then
            insert into public.provider_connections(owner_id,provider,destination,model)
                values(uid,vendor,endpoint,chosen_model) returning * into row_data;
            insert into dew_private.connection_keys values(uid,vendor,vault.create_secret(api_key));
        else
            perform vault.update_secret(v_secret_id,api_key);
            update public.provider_connections c set model=chosen_model,revision=gen_random_uuid()
                where c.owner_id=uid and c.provider=vendor returning * into row_data;
        end if;
    elsif v_secret_id is null then raise exception 'Connection not found';
    elsif op='remove' then
        delete from public.provider_connections c where c.owner_id=uid and c.provider=vendor;
        return '{}'::jsonb;
    elsif op='restore' then
        select decrypted_secret into strict restored from vault.decrypted_secrets where id=v_secret_id;
    elsif op is distinct from 'check' then raise exception 'Invalid request';
    end if;
    return jsonb_build_object('revision',row_data.revision,'key',restored);
end;
$$;
revoke all on function public.dew_connection(text,text,text,text,text,uuid) from public, anon;
grant execute on function public.dew_connection(text,text,text,text,text,uuid) to authenticated;
