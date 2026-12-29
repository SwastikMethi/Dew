-- Disposable database only. Requires the auth and Vault fixtures.
begin;
set local plpgsql.check_asserts = on;
insert into auth.users(id) values ('aaaa0000-0000-4000-8000-000000000001'),('bbbb0000-0000-4000-8000-000000000002');
insert into auth.sessions(id,user_id) select id,id from auth.users;
set local role authenticated;
do $$
declare
    a uuid := 'aaaa0000-0000-4000-8000-000000000001';
    b uuid := 'bbbb0000-0000-4000-8000-000000000002';
    claims jsonb;
    rev uuid;
    replacement uuid;
begin
    claims := jsonb_build_object('sub',a,'session_id',a,'is_anonymous',false,'amr',
        jsonb_build_array(jsonb_build_object('method','otp','timestamp',extract(epoch from now()))));
    perform set_config('request.jwt.claims', claims::text,true);
    rev := (public.dew_connection('save','openai','https://api.openai.com/v1','example','test-only')->>'revision')::uuid;
    assert (select count(*) from public.provider_connections) = 1;
    perform set_config('request.jwt.claims',(claims||jsonb_build_object('sub',b,'session_id',b))::text,true);
    assert (select count(*) from public.provider_connections) = 0;
    begin
        perform public.dew_connection('restore','openai','https://api.openai.com/v1',expected=>rev);
        assert false;
    exception when raise_exception then assert sqlerrm='Connection changed'; end;
    perform set_config('request.jwt.claims',jsonb_set(claims,'{amr,0,timestamp}',
        to_jsonb(extract(epoch from now() - interval '6 minutes')))::text,true);
    begin
        perform public.dew_connection('restore','openai','https://api.openai.com/v1',expected=>rev);
        assert false;
    exception when raise_exception then assert sqlerrm='Verify by email again'; end;
    perform set_config('request.jwt.claims',(claims-'amr')::text,true);
    begin
        perform public.dew_connection('restore','openai','https://api.openai.com/v1',expected=>rev);
        assert false;
    exception when raise_exception then assert sqlerrm='Verify by email again'; end;
    perform set_config('request.jwt.claims', claims::text,true);
    begin
        perform public.dew_connection('restore','openai','https://other.invalid',expected=>rev);
        assert false;
    exception when raise_exception then assert sqlerrm='Connection changed'; end;
    replacement := (public.dew_connection('save','openai','https://api.openai.com/v1','example','replacement',rev)->>'revision')::uuid;
    assert replacement <> rev;
    assert public.dew_connection('restore','openai','https://api.openai.com/v1',expected=>replacement)->>'key'='replacement';
    perform public.dew_connection('remove','openai','https://api.openai.com/v1',expected=>replacement);
    assert (select count(*) from public.provider_connections) = 0;
    rev := (public.dew_connection('save','openrouter','https://openrouter.ai/api/v1','example','dummy')->>'revision')::uuid;
    assert public.dew_connection('restore','openrouter','https://openrouter.ai/api/v1',expected=>rev)->>'key'='dummy';
    perform public.dew_connection('save','openai','https://api.openai.com/v1','example','test-only');
end;
$$;
reset role;
delete from auth.users where id='aaaa0000-0000-4000-8000-000000000001';
do $$ begin assert not exists (select from vault.secrets); end $$;
rollback;
