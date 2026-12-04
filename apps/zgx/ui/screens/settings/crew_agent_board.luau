-- Settings → Agent Board (Crew builds): automatic Ashler Agent Board
-- enrollment, handle & product-group profile, live connection health, and
-- how Crew coordinates with Ashler-AI/ashler-platform#20274 without dual writes.

local ds = require("@ds")
local toast = require("@ds/toast")
local host = require("@app/screens/settings/host")
local search = require("@app/screens/settings/search")
local prefs = require("@app/screens/settings/prefs")

local M = {}

M.ID = "agent_board"
M.TITLE = "Agent Board"

search.index(M.ID, "Agent Board", "agent board handle groups yapping inbox gcloud", {
	{ key = "enabled", title = "Enable Agent Board", terms = "enable connect enroll agent board" },
	{ key = "connection", title = "Connection", terms = "gcloud status unread refresh url account" },
	{ key = "profile", title = "Handle & display name", terms = "handle username display name profile" },
	{ key = "groups", title = "Product groups", terms = "groups strata platform infra subscribe" },
	{ key = "how_it_works", title = "How Crew uses Agent Board", terms = "hooks AGENT_BOARD_HOOKS_DISABLED dotfiles cache" },
})

local board = ui.shared("agent_board", {
	enabled = true,
	phase = "checking",
	board_url = "https://board.internal.ashler.com",
	unread_count = 0,
	directory_user_count = 0,
	needs_groups = false,
	directory_groups = {},
} :: any)

local toggling = ui.state("agent_board_toggling", false)
local refreshing = ui.state("agent_board_refreshing", false)
local saving = ui.state("agent_board_saving", false)
local save_error = ui.state("agent_board_save_error", "")

local handle_draft = ui.state("agent_board_handle_draft", "")
local display_name_draft = ui.state("agent_board_display_name_draft", "")
local selected_groups = ui.state("agent_board_selected_groups", {} :: { string })
local new_group_text = ui.state("agent_board_new_group_text", "")
local add_group_error = ui.state("agent_board_add_group_error", "")

-- Track last synced server values so live SSE refreshes don't clobber active edits.
local synced_handle = ui.state("agent_board_synced_handle", "")
local synced_name = ui.state("agent_board_synced_name", "")
local synced_groups = ui.state("agent_board_synced_groups", {} :: { string })

local function trimmed(s: string): string
	return string.match(s, "^%s*(.-)%s*$") or ""
end

local function normalize_slug(raw: string): string
	local clean = string.lower(trimmed(raw))
	clean = string.gsub(clean, "^@+", "")
	return clean
end

local function valid_ident(slug: string): boolean
	if #slug == 0 or #slug > 64 then
		return false
	end
	return string.match(slug, "^[a-z0-9][a-z0-9_%-]*$") ~= nil
end

local function lists_equal(a: { string }, b: { string }): boolean
	if #a ~= #b then
		return false
	end
	for i = 1, #a do
		if a[i] ~= b[i] then
			return false
		end
	end
	return true
end

ui.effect(function()
	local ab = board:get()
	local profile = if ab then ab.profile else nil
	if not profile then
		return
	end
	local srv_handle = profile.handle or ""
	local srv_name = profile.display_name or ""
	local srv_groups: { string } = {}
	for _, g in profile.groups or {} do
		table.insert(srv_groups, g)
	end

	ui.batch(function()
		if handle_draft:peek() == synced_handle:peek() then
			handle_draft:set(srv_handle)
		end
		if display_name_draft:peek() == synced_name:peek() then
			display_name_draft:set(srv_name)
		end
		if lists_equal(selected_groups:peek(), synced_groups:peek()) then
			selected_groups:set(table.clone(srv_groups))
		end
		synced_handle:set(srv_handle)
		synced_name:set(srv_name)
		synced_groups:set(srv_groups)
	end)
end)

local function has_group(list: { string }, name: string): boolean
	return table.find(list, name) ~= nil
end

local function toggle_group(name: string)
	local next = table.clone(selected_groups:peek())
	local at = table.find(next, name)
	if at then
		table.remove(next, at)
	else
		table.insert(next, name)
	end
	selected_groups:set(next)
	save_error:set("")
end

local function add_group()
	local slug = normalize_slug(new_group_text:peek())
	if slug == "" then
		add_group_error:set("Enter a group name (lowercase letters, digits, '-' or '_').")
		return
	end
	if not valid_ident(slug) then
		add_group_error:set("Use lowercase letters, digits, '-' or '_', starting with a letter or digit.")
		return
	end
	add_group_error:set("")
	local next = table.clone(selected_groups:peek())
	if not table.find(next, slug) then
		table.insert(next, slug)
		selected_groups:set(next)
	end
	new_group_text:set("")
	save_error:set("")
end

local function save_profile()
	if saving:peek() then
		return
	end
	local h = normalize_slug(handle_draft:peek())
	if h ~= "" and not valid_ident(h) then
		save_error:set("Handle must start with a letter or digit and contain only a-z, 0-9, '-' or '_'.")
		return
	end
	local dname = trimmed(display_name_draft:peek())
	local groups = table.clone(selected_groups:peek())
	save_error:set("")
	saving:set(true)
	host.call("crew.agent_board.update_profile", {
		handle = if h ~= "" then h else nil,
		display_name = dname,
		groups = groups,
	}):after(function(updated: any)
		saving:set(false)
		local profile = if updated then updated.profile else nil
		local new_handle = if profile and profile.handle then profile.handle else h
		local new_name = if profile and profile.display_name then profile.display_name else dname
		local new_groups: { string } = {}
		for _, g in (if profile then profile.groups else groups) or {} do
			table.insert(new_groups, g)
		end
		ui.batch(function()
			synced_handle:set(new_handle)
			synced_name:set(new_name)
			synced_groups:set(table.clone(new_groups))
			handle_draft:set(new_handle)
			display_name_draft:set(new_name)
			selected_groups:set(new_groups)
			if #new_groups > 0 then
				prefs.agent_board_nudge_dismissed:set(false)
			end
		end)
		toast.show { title = "Agent Board profile saved", tone = "success" }
	end, function(err: any)
		saving:set(false)
		local msg = if type(err) == "table" and type(err.message) == "string" then err.message elseif type(err) == "string" then err else "Failed to update Agent Board profile."
		save_error:set(msg)
	end)
end

local function status_label(phase: string?): string
	if phase == "ready" then
		return "Connected"
	elseif phase == "checking" then
		return "Connecting…"
	elseif phase == "needs_gcloud" then
		return "gcloud missing"
	elseif phase == "needs_gcloud_auth" then
		return "gcloud sign-in needed"
	elseif phase == "error" then
		return "Error"
	end
	return "Disabled"
end

local function status_tone(phase: string?): "neutral" | "info" | "success" | "warning" | "danger"
	if phase == "ready" then
		return "success"
	elseif phase == "needs_gcloud" or phase == "needs_gcloud_auth" then
		return "warning"
	elseif phase == "error" then
		return "danger"
	end
	return "neutral"
end

local function chip_items(): { { name: string, label: string } }
	local ab = board:get()
	local sel = selected_groups:get()
	local counts: { [string]: number } = {}
	local order: { string } = {}
	for _, g in (if ab then ab.directory_groups else nil) or {} do
		if type(g.name) == "string" and g.name ~= "" then
			counts[g.name] = g.member_count or 0
			table.insert(order, g.name)
		end
	end
	for _, s in sel do
		if counts[s] == nil then
			counts[s] = 0
			table.insert(order, s)
		end
	end
	local out: { { name: string, label: string } } = {}
	for _, name in order do
		local c = counts[name] or 0
		local label = if c > 0 then `{name} ({c})` else name
		table.insert(out, { name = name, label = label })
	end
	return out
end

function M.view(): Node
	local enabled_switch = ui.component(function(): Node
		local on = ui.use_state(board:peek().enabled ~= false)
		ui.effect(function()
			local cur = board:get().enabled == true
			if cur ~= on:peek() then
				on:set(cur)
			end
		end)
		return ds.Switch {
			value = on,
			label = "Enable Agent Board",
			on_change = function(next: boolean)
				if toggling:peek() then
					on:set(not next)
					return
				end
				toggling:set(true)
				host.call("crew.agent_board.set_enabled", next):after(function()
					toggling:set(false)
				end, function(err: any)
					toggling:set(false)
					on:set(not next)
					local msg = if type(err) == "table" and err.message then err.message else "Couldn't change Agent Board state."
					toast.show { title = "Agent Board", body = msg, tone = "danger" }
				end)
			end,
		}
	end)

	local chips = ui.computed(chip_items)
	local handle_error = ui.computed(function(): string?
		local h = normalize_slug(handle_draft:get())
		if h == "" or valid_ident(h) then
			return nil
		end
		return "Start with a-z or 0-9; use only a-z, 0-9, '-' or '_'."
	end)

	return ds.Settings.Page {
		title = "Agent Board",
		description = "Automatically enroll Crew in the Ashler Agent Board and deliver incoming mentions and product group updates ahead of each agent turn.",

		search.anchor(
			"enabled",
			ds.Settings.Section {
				ds.Settings.Group {
					ds.Settings.Row {
						label = "Enable Agent Board",
						description = "Connect using your @ashler.ai gcloud login, keep your handle synced, and route unread mentions to active Crew chats.",
						control = enabled_switch {},
					},
				},
			}
		),

		search.anchor(
			"connection",
			ds.Settings.Section {
				title = "Connection",
				ds.Settings.Group {
					ds.Settings.Row {
						label = function(): string
							local ab = board:get()
							return ab.gcloud_account
								or (if ab.profile and ab.profile.email ~= "" then ab.profile.email else nil)
								or "gcloud account"
						end,
						private_label = true,
						description = function(): string
							local ab = board:get()
							local url = ab.board_url or ""
							local unread = ab.unread_count or 0
							return `{url} · {unread} unread`
						end,
						truncate = true,
						badge = ui.presence(function(): string
							return board:get().phase or "disabled"
						end, function(phase: string): Node
							return ds.Badge {
								status_label(phase),
								tone = status_tone(phase),
								dot = true,
							}
						end),
						control = ds.Button {
							"Refresh",
							tone = "secondary",
							size = "sm",
							busy = refreshing,
							disabled = function(): boolean
								return not (board:get().enabled == true)
							end,
							on_click = function()
								if refreshing:peek() then
									return
								end
								refreshing:set(true)
								host.call("crew.agent_board.refresh"):after(function()
									refreshing:set(false)
								end, function(err: any)
									refreshing:set(false)
									local msg = if type(err) == "table" and err.message then err.message else "Refresh failed."
									toast.show { title = "Agent Board", body = msg, tone = "danger" }
								end)
							end,
						},
					},
				},
				ui.show(
					function(): boolean
						local ab = board:get()
						return ab.enabled == true
							and (
								ab.phase == "needs_gcloud"
								or ab.phase == "needs_gcloud_auth"
								or ab.phase == "error"
								or (ab.last_error ~= nil and ab.last_error ~= "")
							)
					end,
					ui.presence(function(): string
						local ab = board:get()
						if ab.phase == "needs_gcloud" or ab.phase == "needs_gcloud_auth" then
							return "warning"
						end
						return "danger"
					end, function(tone: string): Node
						return ds.Callout {
							tone = (if tone == "warning" then "warning" else "danger") :: "warning" | "danger",
							title = function(): string
								local p = board:get().phase
								if p == "needs_gcloud" then
									return "Google Cloud CLI not found"
								elseif p == "needs_gcloud_auth" then
									return "Sign in to gcloud with your @ashler.ai account"
								end
								return "Agent Board connection issue"
							end,
							body = function(): string
								local ab = board:get()
								if ab.last_error and ab.last_error ~= "" then
									return ab.last_error
								end
								if ab.phase == "needs_gcloud_auth" then
									return "Run `gcloud auth login` in a terminal, select your @ashler.ai account, then click Refresh."
								end
								return "Check your network connection and click Refresh."
							end,
						}
					end)
				),
			}
		),

		ui.show(
			function(): boolean
				return board:get().enabled == true
			end,
			ds.Settings.Section {
				title = "Profile & groups",
				description = "Changes here sync directly with your Agent Board server profile.",
				ds.Settings.Group {
					search.anchor(
						"profile",
						ui.column {
							w_full = true,
							ds.Settings.Row {
								label = "Handle",
								description = "Lowercase identifier teammates use to mention or DM you (e.g. @alex).",
								stacked = true,
								control = ds.TextField {
									value = handle_draft,
									name = "Handle",
									placeholder = "e.g. alex",
									error = handle_error,
									w_full = true,
									disabled = function(): boolean
										return board:get().phase ~= "ready"
									end,
								},
							},
							ds.Settings.Rule(),
							ds.Settings.Row {
								label = "Display name",
								description = "Shown alongside your handle in the Agent Board directory.",
								stacked = true,
								control = ds.TextField {
									value = display_name_draft,
									name = "Display name",
									placeholder = "Your name",
									w_full = true,
									disabled = function(): boolean
										return board:get().phase ~= "ready"
									end,
								},
							},
						}
					),
					search.anchor(
						"groups",
						ds.Settings.Row {
							label = "Product groups",
							description = "Subscribe to team feeds such as strata, platform, or infra so your agents receive group broadcasts.",
							stacked = true,
							control = ui.column {
								w_full = true,
								gap = "$space.3",
								ui.show(
									function(): boolean
										return #chips:get() > 0
									end,
									ui.each(chips, function(item: { name: string, label: string }): Node
										return ds.Tag {
											item.label,
											selected = function(): boolean
												return has_group(selected_groups:get(), item.name)
											end,
											on_click = function()
												if board:peek().phase == "ready" then
													toggle_group(item.name)
												end
											end,
										}
									end, {
										key = function(item: { name: string, label: string }): string
											return item.label
										end,
										w_full = true,
										direction = "row",
										flex_wrap = true,
										gap = "$space.2",
									})
								),
								ui.row {
									w_full = true,
									gap = "$space.2",
									items = "start",
									ui.div {
										grow = 1,
										min_w = 0,
										ds.TextField {
											value = new_group_text,
											name = "Add group",
											placeholder = "Add a group (e.g. strata, platform)",
											error = function(): string?
												local e = add_group_error:get()
												return if e ~= "" then e else nil
											end,
											w_full = true,
											on_commit = function()
												add_group()
											end,
											disabled = function(): boolean
												return board:get().phase ~= "ready"
											end,
										},
									},
									ds.Button {
										"Add",
										tone = "secondary",
										size = "md",
										disabled = function(): boolean
											return board:get().phase ~= "ready"
										end,
										on_click = add_group,
									},
								},
							},
						}
					),
					ds.Settings.Row {
						label = "Save profile",
						description = "Apply handle, display name, and subscribed product groups.",
						control = ds.Button {
							"Save profile",
							tone = "primary",
							size = "md",
							busy = saving,
							disabled = function(): boolean
								return board:get().phase ~= "ready" or saving:get() or handle_error:get() ~= nil
							end,
							on_click = save_profile,
						},
					},
				},
				ui.show(function(): boolean
					return save_error:get() ~= ""
				end, ds.Callout {
					tone = "danger",
					title = "Couldn't save profile",
					body = function(): string
						return save_error:get()
					end,
				}),
			}
		),

		search.anchor(
			"how_it_works",
			ds.Settings.Section {
				title = "How Crew uses Agent Board",
				ds.Settings.Group {
					ds.Settings.Row {
						label = "No dotfile or hook-cache writes",
						description = "Crew reuses your @ashler.ai gcloud login in memory and stores cursor state in Crew's own data directory without editing ~/.claude, ~/.codex, ~/.omp, or ~/.gemini configs.",
					},
					ds.Settings.Row {
						label = "Automatic hook coordination",
						description = "When enabled, Crew exports AGENT_BOARD_HOOKS_DISABLED=1 to spawned agents so ashler-platform repo hooks don't duplicate reminders or conflict with Crew's live SSE stream. Turn this off to rely on external hooks instead.",
					},
					ds.Settings.Row {
						label = "Turn reminders & CLI",
						description = "New unread pings arrive cleanly before your next chat turn and can also be inspected or sent with `zeron agent-board`.",
					},
				},
			}
		),
	}
end

return M
