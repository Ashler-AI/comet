local function node(app: any, kind: string?, label: string): string?
	local pattern = if kind then ` {kind} "{label}"` else ` "{label}"`
	for line in app:tree():gmatch("[^\n]+") do
		if line:find(pattern, 1, true) then
			return line:match("@(%d+)")
		end
	end
	return nil
end

local function line_of(app: any, text: string): number?
	local n = 0
	for line in app:tree():gmatch("[^\n]+") do
		n += 1
		if line:find(text, 1, true) and not line:find(" hidden", 1, true) then
			return n
		end
	end
	return nil
end

local function settle(app: any)
	app:frames(30)
end

local function options(app: any): { [string]: string }
	return (app:state("test_picker_options") or {}) :: { [string]: string }
end

test("moving between models keeps the reasoning slider", function()
	local app = mount("picker_fixture.luau")
	app:resize(600, 700)
	settle(app)
	app:click('role:button "Model"')
	settle(app)
	local groove = node(app, nil, "REASONING")
	local title = node(app, "text", "REASONING")
	expect(groove).never.to_be_nil()

	app:set_state("test_picker_model", "opus")
	settle(app)
	expect(`groove @{node(app, nil, "REASONING")}`).to_be(`groove @{groove}`)
	expect(`title @{node(app, "text", "REASONING")}`).to_be(`title @{title}`)
	app:set_state("test_picker_model", "gpt")
	settle(app)
	expect(`groove @{node(app, nil, "REASONING")}`).to_be(`groove @{groove}`)
	expect(app:state("test_picker_effort")).to_be("medium")
	app:click('"REASONING"[2]')
	app:key("End")
	settle(app)
	expect(app:state("test_picker_effort")).to_be("xhigh")
	expect(app:wait('"Extra high"', { timeout_ms = 2000 })).to_be(true)

	app:set_state("test_picker_model", "mini")
	settle(app)
	expect(node(app, nil, "REASONING")).to_be_nil()
	app:set_state("test_picker_model", "sonnet")
	settle(app)
	expect(node(app, nil, "REASONING")).never.to_be_nil()
end)

test("a model's options sit under it, above its reasoning, and are picked beside it", function()
	local app = mount("picker_fixture.luau")
	app:resize(700, 700)
	app:set_state("test_picker_model", "fusion")
	settle(app)
	app:click('role:button "Model"')
	settle(app)
	local lead = line_of(app, 'button "Lead"')
	local sidekick = line_of(app, 'button "Sidekick"')
	local reasoning = line_of(app, '"REASONING"')
	expect(lead).never.to_be_nil()
	expect(sidekick).never.to_be_nil()
	expect(reasoning).never.to_be_nil()
	expect((lead :: number) < (sidekick :: number)).to_be(true)
	expect((sidekick :: number) < (reasoning :: number)).to_be(true)
	app:click('role:button "Lead"')
	settle(app)
	expect(app:has('role:option ~"Fable 5.1" >> ~"Default"')).to_be(true)
	app:click('role:option ~"GPT-6 Sol"')
	settle(app)
	expect(options(app).lead).to_be("sol")
	expect(app:has('role:button "Lead" >> ~"GPT-6 Sol"')).to_be(true)
	app:click('role:button "Lead"')
	settle(app)
	app:click('role:option ~"Fable 5.1"')
	settle(app)
	expect(options(app).lead).to_be(nil)
	app:set_state("test_picker_model", "sonnet")
	settle(app)
	expect(line_of(app, 'button "Lead"')).to_be_nil()
	expect(node(app, nil, "REASONING")).never.to_be_nil()
	expect(app:error()).to_be(nil)
end)

test("a model's options are as wide as the menu's rows", function()
	local app = mount("picker_fixture.luau")
	app:resize(700, 700)
	app:set_state("test_picker_model", "fusion")
	settle(app)
	app:click('role:button "Model"')
	settle(app)
	local function across(row: string): string
		for line in app:tree():gmatch("[^\n]+") do
			if line:find(row, 1, true) and not line:find(" hidden", 1, true) then
				local x, w = line:match(" (%d+),%d+ (%d+)x%d+")
				return `{x} {w}`
			end
		end
		return "none"
	end
	local model = across('option "Fusion"')
	expect(model).never.to_be("none")
	expect(across('button "Lead"')).to_be(model)
	expect(across('button "Sidekick"')).to_be(model)
	app:click('role:button "Lead"')
	settle(app)
	local row_x, row_w = model:match("(%d+) (%d+)")
	local choices = tonumber(across('listbox "Lead"'):match("^%d+")) or 0
	expect(choices > (tonumber(row_x) :: number) + (tonumber(row_w) :: number)).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("Fusion is picked like any model, its options then under it", function()
	local app = mount("picker_fixture.luau")
	app:resize(700, 700)
	app:click('role:button "Model"')
	settle(app)
	app:click(".folded")
	settle(app)
	app:click('role:tab "Devin"')
	settle(app)
	app:hover('role:option ~"Fusion"')
	app:wait("#a-moment-passes", { timeout_ms = 400 })
	settle(app)
	expect(line_of(app, '"Fusion options"')).to_be_nil()
	app:click('role:option ~"Fusion"')
	settle(app)
	expect(app:state("test_picker_model")).to_be("fusion")
	if not app:has('role:button "Lead"') then
		app:click('role:button "Model"')
		settle(app)
	end
	local lead = line_of(app, 'button "Lead"')
	local sidekick = line_of(app, 'button "Sidekick"')
	expect(lead).never.to_be_nil()
	expect(sidekick).never.to_be_nil()
	expect(app:error()).to_be(nil)
end)

test("moving between tabs keeps the panel's size, its list changing in place", function()
	local app = mount("picker_fixture.luau")
	app:resize(600, 700)
	settle(app)
	app:click('role:button "Model"')
	settle(app)
	app:click(".folded")
	settle(app)
	local function panel(): (string?, string?)
		for line in app:tree():gmatch("[^\n]+") do
			local id, size = line:match("@(%d+) dialog %S+ (%d+x%d+)")
			if id then
				return id, size
			end
		end
		return nil, nil
	end
	local id, size = panel()
	expect(id).never.to_be_nil()
	local reasoning = app:count('"REASONING"')
	for _, tab in { "Codex", "Starred", "Devin", "Claude" } do
		app:click(`role:tab "{tab}"`)
		for _ = 1, 20 do
			app:frames(1)
			local now_id, now_size = panel()
			expect(`{tab}: @{now_id} {now_size}`).to_be(`{tab}: @{id} {size}`)
			expect(app:count('"REASONING"')).to_be(reasoning)
		end
	end
	expect(app:has('role:option ~"Sonnet"')).to_be(true)
	expect(app:has('role:option ~"GPT"')).to_be(false)
	app:type('role:textbox "Search"', "zz")
	for _ = 1, 20 do
		app:frames(1)
		local now_id, now_size = panel()
		expect(`search: @{now_id} {now_size}`).to_be(`search: @{id} {size}`)
	end
	expect(app:has('role:option ~"Sonnet"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("with no model chosen, the picker opens out rather than folding onto nothing", function()
	local app = mount("picker_fixture.luau")
	app:resize(900, 700)
	settle(app)
	app:set_state("test_picker_model", "gone-from-the-catalog")
	settle(app)
	app:click('role:button "Model"')
	settle(app)
	local rows = 0
	for line in app:tree():gmatch("[^\n]+") do
		if line:find(" option ", 1, true) and not line:find(" hidden", 1, true) then
			rows += 1
		end
	end
	expect(rows > 0).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("while its catalog is on its way, the model holds its shape rather than saying Choose", function()
	local app = mount("chat_fixture.luau")
	app:resize(1100, 760)
	app:command("go_s1")
	app:frames(20)
	local catalog = app:state("chat.catalog")
	app:set_state("chat.catalog", { state = "looking", complete = false, harnesses = {}, models = {} })
	app:frames(5)
	expect(app:has('#composer-toolbar >> "Choose…"')).to_be(false)
	app:set_state("chat.catalog", { state = "ready", complete = true, harnesses = {}, models = {} })
	app:frames(5)
	expect(app:has('#composer-toolbar >> "Choose…"')).to_be(true)
	app:set_state("chat.catalog", catalog)
end)

test("a model its catalog doesn't list keeps its agent's mark and tab", function()
	local app = mount("picker_fixture.luau")
	app:set_state("test_picker_model", "devin/swe-9")
	settle(app)
	expect(app:tree():find("Unlisted", 1, true) ~= nil).to_be(true)
	app:click('role:button "Model"')
	settle(app)
	expect(app:tree():find("Search Devin models", 1, true) ~= nil).to_be(true)
	expect(app:tree():find("Search Claude models", 1, true) ~= nil).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("switching to a model without an option clears stale option picks", function()
	local app = mount("picker_fixture.luau")
	app:resize(700, 700)
	app:set_state("test_picker_model", "fusion")
	settle(app)
	app:click('role:button "Model"')
	settle(app)
	app:click('role:button "Lead"')
	settle(app)
	app:click('role:option ~"GPT-6 Sol"')
	settle(app)
	expect(options(app).lead).to_be("sol")

	app:click(".folded")
	settle(app)
	app:click('role:tab "Claude"')
	settle(app)
	app:click('role:option ~"Sonnet"')
	settle(app)
	expect(app:state("test_picker_model")).to_be("sonnet")
	expect(options(app).lead).to_be_nil()
	expect(app:error()).to_be(nil)
end)

test("Codex offers Persistent only on models that advertise it", function()
	local app = mount("picker_fixture.luau")
	app:resize(700, 700)
	local high = { value = "high", label = "High" }
	local ultra = { value = "ultra", label = "Ultra" }
	local persistent = { value = "persistent", label = "Persistent" }
	app:set_state("test_picker_models", {
		{ value = "astra", label = "Astra", harness = "codex", efforts = { high, ultra, persistent }, effort = "high" },
		{ value = "sol", label = "Sol", harness = "codex", efforts = { high, ultra }, effort = "high" },
	})
	app:set_state("test_picker_model", "astra")
	settle(app)
	app:click('role:button "Model"')
	local function highest(): string
		settle(app)
		app:click('role:group "REASONING"')
		app:key("End")
		settle(app)
		return app:state("test_picker_effort")
	end
	expect(highest()).to_be("persistent")
	expect(app:wait('"Persistent"', { timeout_ms = 2000 })).to_be(true)
	app:set_state("test_picker_model", "sol")
	expect(highest()).to_be("ultra")
end)

test("switching providers clears incompatible crewAccountId and keeps compatible ones", function()
	local app = mount("picker_fixture.luau")
	app:resize(700, 700)
	app:set_state("test_picker_models", {
		{
			value = "claude-opus",
			label = "Claude Opus",
			harness = "claude",
			options = {
				{
					id = "crewAccountId",
					label = "Account",
					default = "auto",
					choices = {
						{ id = "auto", label = "Automatic · shared pool" },
						{ id = "acct-claude-1", label = "claude@ashler.ai" },
					},
				},
			},
		},
		{
			value = "claude-sonnet",
			label = "Claude Sonnet",
			harness = "claude",
			options = {
				{
					id = "crewAccountId",
					label = "Account",
					default = "auto",
					choices = {
						{ id = "auto", label = "Automatic · shared pool" },
						{ id = "acct-claude-1", label = "claude@ashler.ai" },
					},
				},
			},
		},
		{
			value = "codex-gpt",
			label = "Codex GPT",
			harness = "codex",
			options = {
				{
					id = "crewAccountId",
					label = "Account",
					default = "auto",
					choices = {
						{ id = "auto", label = "Automatic · shared pool" },
						{ id = "acct-openai-1", label = "codex@ashler.ai" },
					},
				},
			},
		},
		{ value = "antigravity-pro", label = "Antigravity Pro", harness = "devin" },
	})
	app:set_state("test_picker_model", "claude-opus")
	app:set_state("test_picker_options", { crewAccountId = "acct-claude-1" })
	settle(app)
	expect(options(app).crewAccountId).to_be("acct-claude-1")

	-- Same provider retains the compatible pinned account.
	app:set_state("test_picker_model", "claude-sonnet")
	settle(app)
	expect(options(app).crewAccountId).to_be("acct-claude-1")

	-- Switching to Codex via the picker drops Anthropic's crewAccountId.
	app:click('role:button "Model"')
	settle(app)
	app:click(".folded")
	settle(app)
	app:click('role:tab "Codex"')
	settle(app)
	app:click('role:option ~"Codex GPT"')
	settle(app)
	expect(app:state("test_picker_model")).to_be("codex-gpt")
	expect(options(app).crewAccountId).to_be_nil()

	-- Switching from Claude to a model with no crewAccountId option clears it too.
	app:set_state("test_picker_model", "claude-opus")
	app:set_state("test_picker_options", { crewAccountId = "acct-claude-1" })
	settle(app)
	expect(options(app).crewAccountId).to_be("acct-claude-1")
	app:set_state("test_picker_model", "antigravity-pro")
	settle(app)
	expect(options(app).crewAccountId).to_be_nil()

	-- Hydrating a stale Anthropic crewAccountId while on Codex clears it immediately.
	app:set_state("test_picker_model", "codex-gpt")
	settle(app)
	app:set_state("test_picker_options", { crewAccountId = "acct-claude-1" })
	settle(app)
	expect(options(app).crewAccountId).to_be_nil()
	expect(app:error()).to_be(nil)
end)
