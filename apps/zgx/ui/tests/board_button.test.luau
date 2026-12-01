-- Crew's Board button on a chat's head (screens/shell/page.luau): there
-- while the chat shown leads a board this device follows, saying how far it
-- is, and opening the board's live page in the chat's browser panel. On the
-- shell in ui/board_button_fixture.luau.

local PAGE = "http://127.0.0.1:41234/b/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/"

local function open(): any
	local app = mount("board_button_fixture.luau")
	app:resize(1200, 800)
	app:frames(30)
	app:click('#shell-sidebar >> role:button "Fix the build"')
	app:frames(30)
	return app
end

local function board(chat: string, done: number, total: number, open: boolean): any
	return { chat = chat, title = "Count the lines", page = PAGE, done = done, total = total, working = 1, asks = 0, open = open }
end

test("a chat that leads a board shows the Board button, with how far it is, and nothing else does", function()
	local app = open()
	expect(app:has("#board-button")).to_be(false)
	-- Another chat's board: not this one's button.
	app:set_state("board_fixture.boards", { board("a2", 1, 3, true) })
	app:frames(10)
	expect(app:has("#board-button")).to_be(false)
	app:set_state("board_fixture.boards", { board("a1", 2, 4, true) })
	app:frames(10)
	expect(app:has("#board-button")).to_be(true)
	expect(app:text("#board-button")).to_contain("Board")
	-- (Its count and glyph are parts of the button: the tree says them.)
	expect(app:tree("#board-button")).to_contain('text "2/4"')
	expect(app:tree("#board-button")).to_contain('"Working"')
	-- As the board moves, so does the button.
	app:set_state("board_fixture.boards", { board("a1", 4, 4, false) })
	app:frames(10)
	expect(app:tree("#board-button")).to_contain('text "4/4"')
	expect(app:tree("#board-button")).never.to_contain('"Working"')
	-- Its board gone, the button goes.
	app:set_state("board_fixture.boards", {})
	app:frames(10)
	expect(app:has("#board-button")).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("the Board button opens the board's live page in the chat's browser panel", function()
	local app = open()
	app:set_state("board_fixture.boards", { board("a1", 2, 4, true) })
	app:frames(10)
	app:click('#board-button >> role:button "Board"')
	app:frames(30)
	expect(app:state("board_fixture.opened")).to_be(PAGE)
	expect(app:error()).to_be_nil()
end)
