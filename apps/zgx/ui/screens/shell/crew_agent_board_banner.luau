-- Dismissible chat nudge banner shown in Crew builds when Agent Board is
-- connected (`phase == "ready"`) and the user has not subscribed to any
-- product groups yet (`needs_groups == true`).

local ds = require("@ds")
local crew = require("@account/crew")
local prefs = require("@app/screens/settings/prefs")
local route = require("@app/screens/shell/route")

local board = ui.shared("agent_board", {} :: any)

return function(visible: (() -> boolean)?): Node
	return ui.show(
		function(): boolean
			if not crew.on then
				return false
			end
			if visible and not visible() then
				return false
			end
			if prefs.agent_board_nudge_dismissed:get() then
				return false
			end
			local ab = board:get()
			return ab ~= nil and ab.enabled == true and ab.phase == "ready" and ab.needs_groups == true
		end,
		ui.div {
			id = "agent-board-groups-banner",
			w_full = true,
			shrink = 0,
			ds.Banner {
				edge = true,
				tone = "info",
				icon = "users-group-rounded",
				title = "Pick your Agent Board groups",
				body = "Choose product groups so Crew routes relevant team pings to your agents.",
				action = {
					label = "Choose groups",
					primary = true,
					on_click = function()
						route.settings("agent_board")
					end,
				},
				on_dismiss = function()
					prefs.agent_board_nudge_dismissed:set(true)
				end,
			},
		}
	)
end
