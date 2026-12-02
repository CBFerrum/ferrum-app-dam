-- Views of a web address, counted per usage and day (no visitor, no address, no cookie kept). A usage that is deleted
-- takes its counts with it.
create table dam_web_view (
  tenant_id uuid not null references tenant(id) on delete cascade,
  usage_id uuid not null,
  day date not null,
  views bigint not null default 0 check (views >= 0),
  primary key (tenant_id, usage_id, day),
  foreign key (tenant_id, usage_id) references e_asset_usage (tenant_id, id) on delete cascade
);
alter table dam_web_view enable row level security;
alter table dam_web_view force row level security;
create policy tenant_isolation on dam_web_view
  using (tenant_id = (select ferrum_tenant()) or (select ferrum_is_system()))
  with check (tenant_id = (select ferrum_tenant()) or (select ferrum_is_system()));
