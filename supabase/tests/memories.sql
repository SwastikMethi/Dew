-- Run in a disposable project as postgres. All fixtures roll back.
begin;
set local plpgsql.check_asserts = on;
insert into auth.users (id) values
    ('aaaa0000-0000-4000-8000-000000000001'),
    ('bbbb0000-0000-4000-8000-000000000002');

set local role authenticated;
set local request.jwt.claims = '{"sub":"aaaa0000-0000-4000-8000-000000000001","is_anonymous":false}';
insert into public.memories (kind, topic_key, body) values ('preference','length','short');
insert into public.memories (kind, topic_key, body, project_id, project_name)
    values ('project_summary','summary',repeat('s',900),'11111111-1111-4111-8111-111111111111','Dew');

do $$
declare
    note public.memories;
    other constant uuid := 'bbbb0000-0000-4000-8000-000000000002';
begin
    select * into strict note from public.memories where kind = 'preference';
    assert note.owner_id = auth.uid() and note.revision = 1;
    perform set_config('test.note', note.id::text, true);
    begin
        insert into public.memories (kind,topic_key,body) values ('preference','length','long');
        raise exception 'duplicate topic';
    exception when unique_violation then null;
    end;
    begin
        insert into public.memories (kind,topic_key,body,project_id,project_name)
            select kind,topic_key,body,project_id,project_name from public.memories where project_id is not null;
        raise exception 'duplicate project';
    exception when unique_violation then null;
    end;
    begin
        insert into public.memories (kind,topic_key,body) values ('project_summary','summary','missing project');
        raise exception 'missing scope';
    exception when check_violation then null;
    end;
    begin
        update public.memories set body = repeat('x',301) where id = note.id;
        raise exception 'oversize note';
    exception when check_violation then null;
    end;
    begin
        update public.memories set owner_id = other where id = note.id;
        raise exception 'transferred ownership';
    exception when insufficient_privilege then null;
    end;
    begin
        insert into public.memories (owner_id,kind,topic_key,body) values (other,'fact','test','forged');
        raise exception 'forged owner';
    exception when insufficient_privilege then null;
    end;
    update public.memories set body = 'brief' where id = note.id and revision = 1;
    assert exists (select from public.memories where id = note.id and revision = 2 and updated_at > note.updated_at);
    update public.memories set body = 'stale' where id = note.id and revision = 1;
    assert not found;
    delete from public.memories where id = note.id and revision = 1;
    assert not found;
end;
$$;

set local request.jwt.claims = '{"sub":"bbbb0000-0000-4000-8000-000000000002","is_anonymous":false}';
do $$
declare
    target constant uuid := current_setting('test.note')::uuid;
begin
    assert not exists (select from public.memories);
    update public.memories set body = 'changed' where id = target;
    assert not found;
    delete from public.memories where id = target;
    assert not found;
    begin
        update public.memories set owner_id = auth.uid() where id = target;
        raise exception 'claimed another owner';
    exception when insufficient_privilege then null;
    end;
    insert into public.memories (kind,topic_key,body) values ('preference','length','long');
    insert into public.memories (kind,topic_key,body,project_id,project_name)
        values ('project_summary','summary','other','11111111-1111-4111-8111-111111111111','Dew');
    delete from public.memories where kind = 'preference' and revision = 1;
    assert found;
    assert (select count(*) from public.memories) = 1;
end;
$$;

set local request.jwt.claims = '{"sub":"aaaa0000-0000-4000-8000-000000000001","is_anonymous":true}';
do $$
begin
    assert not exists (select from public.memories);
    update public.memories set body = 'anonymous';
    assert not found;
    delete from public.memories;
    assert not found;
    begin
        insert into public.memories (kind,topic_key,body) values ('fact','test','anonymous');
        raise exception 'anonymous write';
    exception when insufficient_privilege then null;
    end;
end;
$$;

set local role anon;
set local request.jwt.claims = '{}';
do $$
begin
    assert not has_any_column_privilege('public.memories', 'SELECT,INSERT,UPDATE');
    assert not has_table_privilege('public.memories', 'DELETE,TRUNCATE');
end;
$$;
reset role;
do $$
begin
    assert exists (select from public.memories where id = current_setting('test.note')::uuid and body = 'brief');
    delete from auth.users where id = 'aaaa0000-0000-4000-8000-000000000001';
    assert not exists (select from public.memories where owner_id = 'aaaa0000-0000-4000-8000-000000000001');
    assert exists (select from public.memories where owner_id = 'bbbb0000-0000-4000-8000-000000000002');
end;
$$;
rollback;
