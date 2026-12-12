-- The shell's fixture with Crew's boards on hand (src/crew_board.rs's shared
-- `boards`), for the Board button on a chat's head (screens/shell/page.luau):
-- a test sets `board_fixture.boards` to the rows the engine would send, and
-- reads `board_fixture.opened` for the page the button asked the panel for.

local node = require("./shell_fixture")
local Links = require("@ds/links")

local rows = ui.state("board_fixture.boards", nil :: any)
local boards = ui.shared("boards", {} :: { any })
ui.effect(function()
	local set = rows:get()
	if set then
		boards:set(set)
	end
end)

local opened = ui.state("board_fixture.opened", "")
local panel = Links.panel
Links.panel = function(url: string): boolean
	opened:set(url)
	return if panel then panel(url) else false
end

return node
