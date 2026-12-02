-- Single-select questions auto-advance through pages and auto-submit on the
-- last selection after a brief beat (matching Zeron's composer.rs), so the
-- user doesn't have to click Submit after picking an option. Multi-select
-- questions still wait for Submit, and changing the pick, typing, or going
-- back cancels the pending auto-submit.

local function mount_s2(): any
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	app:command("go_s2")
	app:frames(20)
	return app
end

local function wait_ms(app: any, ms: number)
	app:wait('"never shown, only waited past"', { timeout_ms = ms })
end

local function count_matches(text: string, needle: string): number
	local n = 0
	local start = 1
	while true do
		local found = string.find(text, needle, start, true)
		if not found then
			break
		end
		n += 1
		start = found + #needle
	end
	return n
end

test("Question card: single-select auto-submits after clicking an option", function()
	local app = mount_s2()
	app:command("ask_question")
	app:frames(15)
	expect(app:has('role:radio "A new branch"')).to_be(true)
	app:click('role:radio "A new branch"')
	wait_ms(app, 450)
	expect(app:state("calls")).to_contain("answer:s2:q1:fix:")
	expect(count_matches(app:state("calls"), "answer:s2:q1:")).to_be(1)
	expect(app:has('role:radio "A new branch"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("Question card: multi-page single-select auto-advances and auto-submits on the last page", function()
	local app = mount_s2()
	app:command("ask_question_multi_page")
	app:frames(15)
	expect(app:has('role:radio "A new branch"')).to_be(true)
	app:click('role:radio "A new branch"')
	wait_ms(app, 450)
	-- Page 1 advanced to page 2 with a clean selection.
	expect(app:state("calls")).to_contain("answer:s2:q_pages:fix:")
	expect(app:has('role:radio "Ada"')).to_be(true)
	expect(string.find(app:tree("#chat-composer"):match('radio "Ada"[^\n]*') or "", " checked", 1, true)).to_be(nil)
	expect(string.find(app:tree("#chat-composer"):match('radio "Alan"[^\n]*') or "", " checked", 1, true)).to_be(nil)
	-- Picking on the final page auto-submits and clears the card.
	app:click('role:radio "Alan"')
	wait_ms(app, 450)
	expect(app:state("calls")).to_contain("answer:s2:q_pages:alan:")
	expect(count_matches(app:state("calls"), "answer:s2:q_pages:")).to_be(2)
	expect(app:has('role:radio "Alan"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("Question card: single-select auto-submits on digit key shortcut", function()
	local app = mount_s2()
	app:command("ask_question")
	app:frames(15)
	app:click("#chat-composer >> role:textbox")
	app:frames(5)
	app:key("2")
	wait_ms(app, 450)
	expect(app:state("calls")).to_contain("answer:s2:q1:fix:")
	expect(count_matches(app:state("calls"), "answer:s2:q1:")).to_be(1)
	expect(app:error()).to_be(nil)
end)

test("Question card: switching single-select choice before the delay submits only the final choice once", function()
	local app = mount_s2()
	app:command("ask_question")
	app:frames(15)
	app:click('role:radio "main"')
	app:frames(2)
	app:click('role:radio "A new branch"')
	wait_ms(app, 450)
	expect(app:state("calls")).to_contain("answer:s2:q1:fix:")
	expect(count_matches(app:state("calls"), "answer:s2:q1:main:")).to_be(0)
	expect(count_matches(app:state("calls"), "answer:s2:q1:")).to_be(1)
	expect(app:error()).to_be(nil)
end)

test("Question card: clicking Submit immediately after picking submits only once", function()
	local app = mount_s2()
	app:command("ask_question")
	app:frames(15)
	app:click('role:radio "main"')
	app:frames(2)
	app:click('role:button "Submit"')
	wait_ms(app, 450)
	expect(app:state("calls")).to_contain("answer:s2:q1:main:")
	expect(count_matches(app:state("calls"), "answer:s2:q1:")).to_be(1)
	expect(app:error()).to_be(nil)
end)

test("Question card: multi-select waits for explicit Submit", function()
	local app = mount_s2()
	app:command("ask_question_multi_select")
	app:frames(15)
	app:click('role:checkbox "Lint"')
	wait_ms(app, 450)
	expect(count_matches(app:state("calls"), "answer:s2:q_multi:")).to_be(0)
	expect(app:has('role:checkbox "Tests"')).to_be(true)
	app:click('role:checkbox "Tests"')
	wait_ms(app, 450)
	expect(count_matches(app:state("calls"), "answer:s2:q_multi:")).to_be(0)
	app:click('role:button "Submit"')
	app:frames(10)
	expect(app:state("calls")).to_contain("answer:s2:q_multi:lint,tests:")
	expect(app:error()).to_be(nil)
end)

test("Question card: typing a custom answer cancels pending auto-submit", function()
	local app = mount_s2()
	app:command("ask_question")
	app:frames(15)
	app:click('role:radio "main"')
	app:type("#chat-composer >> role:textbox", "wait")
	wait_ms(app, 450)
	expect(count_matches(app:state("calls"), "answer:s2:q1:")).to_be(0)
	expect(app:has('role:radio "main"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("Question card: going Back restores page 1's pick without auto-advancing", function()
	local app = mount_s2()
	app:command("ask_question_page2")
	app:frames(15)
	app:click('role:button "Back"')
	wait_ms(app, 450)
	expect(app:state("calls")).to_contain("question_back:s2:q2")
	expect(count_matches(app:state("calls"), "answer:s2:q2:")).to_be(0)
	expect(app:has('role:radio "A new branch"')).to_be(true)
	expect(app:tree("#chat-composer"):match('radio "A new branch"[^\n]*')).to_contain(" checked")
	expect(app:error()).to_be(nil)
end)
