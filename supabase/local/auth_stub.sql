-- Empty disposable PostgreSQL database only. Never deploy to Supabase.
create role anon;
create role authenticated;
alter default privileges grant all on tables to anon,authenticated;
create schema auth;
create table auth.users(id uuid primary key);
grant usage on schema auth to authenticated,anon;
create function auth.jwt() returns jsonb language sql stable as $$select current_setting('request.jwt.claims',true)::jsonb$$;
create function auth.uid() returns uuid language sql stable as $$select (auth.jwt()->>'sub')::uuid$$;
