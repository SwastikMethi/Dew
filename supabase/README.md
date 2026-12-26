# Dew memory isolation

Use a disposable Supabase test project. In SQL Editor, run
[the migration](migrations/20261225000100_memories.sql) once, then run
[the policy test](tests/memories.sql) as postgres. The test simulates JWT claims
for two users, an anonymous session and a guest. It rolls back all fixtures.
Success means the script reaches ROLLBACK without errors.

For plain PostgreSQL, use an empty disposable database as a superuser.
From this directory run

```sh
psql -X -v ON_ERROR_STOP=1 -f local/auth_stub.sql -f migrations/20261225000100_memories.sql -f tests/memories.sql
```

Never run the stub on Supabase. It supplies fake Auth functions for SQL tests only.

## Test sign-in from the Windows source build

In the Supabase project, copy the HTTPS Project URL from Connect and the
`sb_publishable_...` key from Settings → API Keys. Use the email templates
below. No database migration is needed just to test sign-in.

Run in PowerShell from the FreeFall workspace after building the Windows client.
The prompts keep values out of command history. Close this shell to discard them.

```powershell
$env:DEW_SUPABASE_URL = Read-Host 'Project URL'
$env:DEW_SUPABASE_PUBLISHABLE_KEY = Read-Host 'Publishable key'
.\target\debug\freefall-windows.exe --bar
```

Expand the bar and open Settings → Memory. Send a code, enter it in Dew,
then restart from the same shell and confirm the account returns. Sign out
before switching users on a shared Windows profile. The refresh token lives
in Windows Credential Manager under `Dew/Supabase/<project host>`.
This source build is for sign-in checks. The packaged launcher still uses
the earlier client and its bundled speech and brain files.

## Live checks

The local Windows builds in `target/debug` and `Dew-local/bin` also read
`FreeFall/.env` when the process has no usable configuration. Set
`DEW_SUPABASE_URL` and `DEW_SUPABASE_PUBLISHABLE_KEY` there. Keep that file
outside both repositories. The app ignores the optional test email.

Run `Dew-local/Test Terra.cmd`, sign in under Settings → Memory and try
`For project "Dew" we chose WebView2`. Look for “Memory saved” on the bar.
Dew saves ordinary notes and updates automatically. Sensitive proposals require approval. In a new chat ask `Where did we leave off on "Dew"?`. Use quotes
around the full name for overlapping names such as Dew and Dew Local.
Summaries keep the latest saved statements up to 900 characters.
Edit or delete them in Settings → Memory.

1. Enable email sign-in and confirmations. Disable anonymous sign-in and other providers.
   Put `Your Dew sign-in code is {{ .Token }}` in both the Magic link or OTP and
   Confirm sign up templates. Remove login links. See [Supabase email OTP](https://supabase.com/docs/guides/auth/auth-email-passwordless).
2. Use two project team inboxes or configure [custom SMTP](https://supabase.com/docs/guides/auth/auth-smtp).
   Set DEW_SUPABASE_URL and DEW_SUPABASE_PUBLISHABLE_KEY locally for the Windows client.
   Keep admin keys and mail credentials out of Dew.
3. Verify new and returning sign-ins. With separate user tokens, create the same
   preference topic for A and B through /rest/v1/memories. Omit owner_id on insert.
   Using B's token and A's row ID, verify GET, PATCH and DELETE with
   `Prefer: return=representation` return empty arrays. Attempts to specify or
   change owner_id must fail. Verify A still sees the original note and can edit
   and delete it by ID and revision. Repeat with the users swapped.
   With only the publishable key, expect access denied.
