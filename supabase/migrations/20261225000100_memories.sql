create table public.memories (
    id uuid primary key default gen_random_uuid(),
    owner_id uuid not null default auth.uid() references auth.users(id) on delete cascade,
    kind text not null check (kind in ('fact', 'preference', 'workflow', 'project_summary')),
    project_id uuid,
    project_name text,
    topic_key text not null check (topic_key ~ '^[a-z][a-z0-9_]{0,63}$'),
    body text not null check (body ~ '[^[:space:]]'),
    revision bigint not null default 1,
    updated_at timestamptz not null default clock_timestamp(),
    check (case when kind = 'project_summary' then
        project_id is not null and project_name is not null
        and project_name ~ '[^[:space:]]' and length(project_name) <= 120
        and topic_key = 'summary' and length(body) <= 900
    else
        project_id is null and project_name is null and length(body) <= 300
    end)
);

create unique index memories_personal_topic on public.memories (owner_id, kind, topic_key)
    where project_id is null;
create unique index memories_project on public.memories (owner_id, project_id)
    where project_id is not null;

create function public.bump_memory_revision() returns trigger
language plpgsql set search_path = '' as $$
begin
    new.revision := old.revision + 1;
    new.updated_at := clock_timestamp();
    return new;
end;
$$;
revoke execute on function public.bump_memory_revision() from public, anon, authenticated;
create trigger memory_edited before update on public.memories
    for each row execute function public.bump_memory_revision();

alter table public.memories enable row level security;
revoke all on public.memories from public, anon, authenticated;
grant select, delete, insert (kind, project_id, project_name, topic_key, body),
    update (body, project_name) on public.memories to authenticated;

create policy own_memories on public.memories for all to authenticated
    using (owner_id = (select auth.uid()) and (select auth.jwt()->>'is_anonymous') = 'false')
    with check (owner_id = (select auth.uid()) and (select auth.jwt()->>'is_anonymous') = 'false');
