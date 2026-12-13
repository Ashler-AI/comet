local motion = require("@self/motion")
local Icon = require("@self/icon")
local prefers = require("@self/prefers")
local locale = require("@self/locale")

local M = {}

export type Kind = "working" | "connecting" | "waiting" | "input" | "approval" | "plan" | "done" | "failed" | "limited" | "woke"

type KindInfo = { glyph: Icon.Name?, label: string, long: string, pulse: boolean? }
local NAMES: { [Kind]: { string } } = {
	working = { "ds.status.working", "ds.status.working" },
	connecting = { "ds.status.connecting", "ds.status.connecting" },
	waiting = { "ds.status.waiting", "ds.status.waiting" },
	input = { "ds.status.input", "ds.status.input_long" },
	approval = { "ds.status.approval", "ds.status.approval_long" },
	plan = { "ds.status.plan", "ds.status.plan_long" },
	done = { "ds.status.done", "ds.status.done_long" },
	failed = { "ds.status.failed", "ds.status.failed" },
	limited = { "ds.status.limited", "ds.status.limited" },
	woke = { "ds.status.woke", "ds.status.woke_long" },
}
local function kind(name: Kind, glyph: Icon.Name?, pulse: boolean?): KindInfo
	local names = NAMES[name]
	return setmetatable({ glyph = glyph, pulse = pulse }, {
		__index = function(_, field: string): string?
			if field == "label" then
				return locale.s(names[1])
			elseif field == "long" then
				return locale.s(names[2])
			end
			return nil
		end,
	}) :: any
end
local KINDS: { [Kind]: KindInfo } = {
	working = kind("working", "status-working", true),
	connecting = kind("connecting", "status-working", true),
	waiting = kind("waiting", "status-working", true),
	input = kind("input", "status-input"),
	approval = kind("approval", "status-approval"),
	plan = kind("plan"),
	done = kind("done", "status-done"),
	failed = kind("failed", "status-failed"),
	limited = kind("limited", "status-failed"),
	woke = kind("woke", "status-woke"),
}
M.KINDS = KINDS

local function hue(kind: Kind): string
	return if kind == "waiting" then "working" else kind
end

local elapsed = locale.elapsed
M.elapsed = elapsed
local ago = locale.ago_short
M.ago = ago

local clock = ui.state("ds_status_clock", os.time())
local due = ui.state("ds_status_clock_due", math.huge)
ui.effect(function()
	local at = due:get()
	if at == math.huge then
		return
	end
	ui.after(math.max(1, at - os.time()) * 1000, function()
		ui.batch(function()
			due:set(math.huge)
			clock:set(os.time())
		end)
	end)
end)
local function next_step(age: number): number
	local span = if age < 3600 then 60 elseif age < 86400 then 3600 elseif age < 7 * 86400 then 86400 else 7 * 86400
	return span - age % span
end
local GRID = 30
function M.since(t: number): number
	local now = math.max(clock:get(), os.time())
	local age = math.max(0, now - t)
	local at = math.ceil((now + next_step(age)) / GRID) * GRID
	if at < due:peek() then
		ui.after(0, function()
			if at < due:peek() then
				due:set(at)
			end
		end)
	end
	return age
end

local RING = ui.shader([[
// Distance to a round-ended arc on the ring (radius R) centred at angle c
// (degrees, clockwise from the top), `ha` degrees either way, hw thick.
fn zr_arc(d:vec2<f32>,R:f32,c:f32,ha:f32,hw:f32)->f32 {
 var th=degrees(atan2(d.x,-d.y));
 var da=th-c; da=da-360.*round(da/360.);
 if abs(da)<=ha { return abs(length(d)-R)-hw; }
 let e=radians(c+sign(da)*ha);
 return length(d-vec2(sin(e),-cos(e))*R)-hw;
}
fn fill(input:FillInput)->vec4<f32> {
 let ink=input.params[0];
 let u=min(input.size.x,input.size.y)/24.;
 let d=input.p-input.size*.5;
 let R=10.*u; let hw=u;
 // One run: the lead sets off, runs two laps, comes home (its rest is the
 // animation's pause between runs, at the run's end: even dashes).
 let RUN=3.9;
 let ph=clamp(input.time,0.,RUN);
 let amp=smoothstep(0.,.55,ph)*(1.-smoothstep(RUN-.75,RUN,ph));
 let tau=clamp(ph/RUN,0.,1.);
 let lead=720.*(.5-.5*cos(3.14159265*tau));
 let speed=sin(3.14159265*tau);
 // Where it pulls from: behind the lead, the more so the faster.
 let pull=lead-14.*speed;
 // Each dash's coverage here, and how stretched the most stretched one
 // covering it is (it lightens as it stretches).
 var a=0.;
 var lit=0.;
 for (var i=0;i<8;i++) {
  let c=45.*f32(i);
  var dl=pull-c; dl=dl-360.*round(dl/360.);
  // Ahead of the pull it reaches a little; behind it, further.
  let sig=select(40.,26.,dl<0.);
  let g=amp*exp(-(dl*dl)/(sig*sig));
  let cov=clamp(.5-zr_arc(d,R,c+sign(dl)*9.*g,10.95*(1.+1.3*g),hw)*input.scale,0.,1.);
  a=max(a,cov);
  lit=max(lit,g*cov);
 }
 // Stretched, stronger: lighter if its ink is light, darker if dark, by as
 // much as 60% at the full stretch.
 let t=.6*lit/max(a,.001);
 let toward=select(vec3(0.),vec3(1.),dot(ink.rgb,vec3(.2126,.7152,.0722))>.5);
 return vec4(mix(ink.rgb,toward,t),ink.a*a);
}
]])

local RUN, REST, FPS = 3.9, 900, 30

-- Crew (docs/crew/zgx-thin-port.md, "Crew's look"): a state as Crew's
-- desktop draws it (crates/ui shell.rs `render_chat_row`, loaders.rs,
-- spaces.rs `status_dot_color`). Done is a plain check, and any other
-- state a small dot, idle too. Working (and waiting, connecting) is Crew's
-- activity glyph: six dots, two by three, `c` wide and `c/2` apart, in the
-- accent's lighter, own and deeper shades by row. Each dot's brightness
-- runs Crew's gradient-spin pulse (proto motion.rs `gspin_opacity`: full,
-- down to a tenth by 45%, up again from 92%), offset by its place on the
-- ring round their edge (`MINI_RING`), 750 ms a turn.
M.CREW = ui.shared("crew", false):peek() == true
local DOTS = ui.shader([[
fn fill(input:FillInput)->vec4<f32> {
 let ink=input.params[0];
 let c=min(input.size.x/2.5,input.size.y/4.);
 let o=(input.size-vec2(2.5*c,4.*c))*.5;
 var cov=0.;
 var alpha=0.;
 var shade=ink.rgb;
 for (var i=0;i<6;i++) {
  let col=f32(i%2);
  let row=f32(i/2);
  let centre=o+vec2(col,row)*1.5*c+vec2(.5*c);
  let k=clamp(.5-(length(input.p-centre)-.5*c)*input.scale,0.,1.);
  if k>cov {
   cov=k;
   var at=col;
   if row==1. { at=select(5.,2.,col==1.); }
   if row==2. { at=select(4.,3.,col==1.); }
   let t=fract(input.time/.75+at/6.);
   var a=.1;
   if t<.45 { a=mix(1.,.1,t/.45); } else if t>=.92 { a=mix(.1,1.,(t-.92)/.08); }
   alpha=a;
   shade=select(select(mix(ink.rgb,vec3(0.),.22),ink.rgb,row==1.),mix(ink.rgb,vec3(1.),.3),row==0.);
  }
 }
 return vec4(shade,ink.a*alpha*cov);
}
]])
-- How strong each state's dot is: Crew's, below full but done's (its
-- words: at full strength the sidebar shouted).
local CREW_DOT: { [string]: { ink: string, strength: number } } = {
	working = { ink = "$zeron.status.working", strength = 0.55 },
	connecting = { ink = "$zeron.status.working", strength = 0.55 },
	waiting = { ink = "$zeron.status.working", strength = 0.55 },
	input = { ink = "$accent", strength = 0.6 },
	approval = { ink = "$accent", strength = 0.6 },
	plan = { ink = "$accent", strength = 0.6 },
	woke = { ink = "$accent", strength = 0.6 },
	failed = { ink = "$danger", strength = 0.65 },
	limited = { ink = "$danger", strength = 0.65 },
	done = { ink = "$zeron.status.done", strength = 0.9 },
	idle = { ink = "$text.primary", strength = 0.14 },
}

function M.in_phase(anim: any, period: number)
	anim.currentTime = ui.now() % period
end

local function looping(props: ContainerProps, start: (el: Element) -> Animation, period: number): Node
	local playing = false
	props.on_visible = function(visible: boolean, el: Element)
		if visible then
			if not playing and not motion.reduced_now() then
				playing = true
				M.in_phase(start(el), period)
			end
		elseif playing then
			playing = false
			anime.utils.remove(el)
		end
	end
	return ui.div(props)
end

local function ring(ink: string, size: number): Node
	return looping({
		w = size,
		h = size,
		shrink = 0,
		bg_shader = RING,
		shader_params = { ink, { 0, 0, 0, 0 }, { 0, 0, 0, 0 }, { 0, 0, 0, 0 } },
	}, function(el)
		return anime.animate(el, {
			shaderTime = { 0, RUN },
			duration = RUN * 1000,
			loop = true,
			loopDelay = REST,
			ease = "linear",
			frameRate = FPS,
		})
	end, RUN * 1000 + REST)
end

function M.Spinner(props: { size: number?, ink: string? }): Node
	return ring(props.ink or "$zeron.status.working", props.size or 14)
end

-- Crew's activity glyph (see `DOTS`) in a `size`-point box: its dots 2
-- points at a sidebar's 13 or less, growing with a bigger box.
local function crew_dots(size: number): Node
	local c = math.max(2, math.floor(size / 6.5 * 2 + 0.5) / 2)
	return ui.div {
		w = size,
		h = size,
		shrink = 0,
		items = "center",
		justify = "center",
		looping({
			w = 2.5 * c,
			h = 4 * c,
			shrink = 0,
			bg_shader = DOTS,
			-- (A token: the theme's accent.)
			shader_params = { "$accent", { 0, 0, 0, 0 }, { 0, 0, 0, 0 }, { 0, 0, 0, 0 } },
		}, function(el)
			return anime.animate(el, {
				shaderTime = { 0, 0.75 },
				duration = 750,
				loop = true,
				ease = "linear",
				frameRate = FPS,
			})
		end, 750),
	}
end

-- Crew's dot for a state (`idle` for none), `size` points across.
local function crew_dot(kind: string, size: number): Node
	local d = CREW_DOT[kind] or CREW_DOT.idle
	return ui.div { w = size, h = size, shrink = 0, rounded = "$radius.full", bg = d.ink, opacity = d.strength }
end

-- A state's glyph as Crew draws it in a `size`-point box: done its check,
-- working its dots, any other state (or none, `idle`) its dot; a state's
-- long name its tooltip.
function M.crew_glyph(kind: string, size: number): Node
	local k = KINDS[kind :: Kind]
	local mark: Node = if kind == "working" or kind == "connecting" or kind == "waiting"
		then crew_dots(size)
		elseif kind == "done" then ui.div {
			color = CREW_DOT.done.ink,
			opacity = CREW_DOT.done.strength,
			Icon { name = "check", size = math.floor(size * 11 / 13 + 0.5) },
		}
		else crew_dot(kind, math.max(5, math.floor(size * 6 / 13 + 0.5)))
	return ui.div {
		w = size,
		h = size,
		shrink = 0,
		items = "center",
		justify = "center",
		tooltip = if k then k.long else nil,
		label = if k then k.long else nil,
		mark,
	}
end

-- Every state's Crew glyph for `size`, built once, one shown at a time as
-- `kind()` moves (connecting and waiting are drawn as working).
local function crew_switch(kind: () -> string, size: number): Node
	return ui.switch(function(): string
		local k = kind()
		return if k == "connecting" or k == "waiting" then "working" else k
	end, {
		working = M.crew_glyph("working", size),
		done = M.crew_glyph("done", size),
		input = M.crew_glyph("input", size),
		approval = M.crew_glyph("approval", size),
		plan = M.crew_glyph("plan", size),
		failed = M.crew_glyph("failed", size),
		limited = M.crew_glyph("limited", size),
		woke = M.crew_glyph("woke", size),
		idle = M.crew_glyph("idle", size),
	})
end

-- A session's state as a Crew sidebar row leads with it (`cur().status`;
-- none, idle), 12 points wide: its glyph follows the state in place.
function M.CrewState(props: { cur: () -> { status: Kind? } }): Node
	local cur = props.cur
	return ui.div {
		w = 12,
		h = 16,
		shrink = 0,
		items = "center",
		justify = "center",
		crew_switch(function(): string
			return cur().status or "idle"
		end, 12),
	}
end

-- A state's glyph, `size` points: working, waiting and connecting their
-- ring (Crew: its glyph, `crew_glyph`).
local function glyph(kind: Kind, size: number): Node?
	if M.CREW then
		return M.crew_glyph(kind, size)
	end
	local k = KINDS[kind]
	if kind == "working" or kind == "connecting" or kind == "waiting" then
		return ring(`$zeron.status.{hue(kind)}`, size)
	end
	return if k.glyph then Icon { name = k.glyph, size = size } else nil
end

function M.StatusIcon(props: { kind: Kind | () -> Kind, size: number? }): Node
	local size = props.size or 16
	local given = props.kind
	if M.CREW then
		-- (Crew's: each state's glyph drawn in its own ink.)
		if type(given) ~= "function" then
			return M.crew_glyph(given :: Kind, size)
		end
		return crew_switch(given :: () -> Kind, size)
	end
	if type(given) ~= "function" then
		local kind = given :: Kind
		return ui.div { shrink = 0, color = `$zeron.status.{hue(kind)}`, glyph(kind, size) }
	end
	local kind = given :: () -> Kind
	local function drawn(): string
		local k = hue(kind())
		return if k == "working" or k == "connecting" then k else "glyph"
	end
	return ui.div {
		shrink = 0,
		color = function(): string
			return `$zeron.status.{hue(kind())}`
		end,
		ui.switch(drawn, {
			working = ring("$zeron.status.working", size),
			connecting = ring("$zeron.status.connecting", size),
			glyph = ui.show(function(): boolean
				return KINDS[kind()].glyph ~= nil
			end, Icon {
				name = function(): Icon.Name
					return KINDS[kind()].glyph or "status-done"
				end,
				size = size,
			}),
		}),
	}
end

M.Status = ui.component(function(props: { kind: Kind, label: string?, since: number? }): Node
	local k = KINDS[props.kind]
	local now = ui.use_state(os.time())
	if props.since and props.kind == "working" then
		ui.every(1000, function()
			now:set(os.time())
		end)
	end
	return ui.row {
		gap = "$space.1",
		items = "center",
		color = `$zeron.status.{hue(props.kind)}`,
		text_size = "$font.size.sm",
		weight = "$font.weight.medium",
		glyph(props.kind, 16),
		ui.text { props.label or locale.t(NAMES[props.kind][1]), literal = true },
		if props.since and props.kind == "working"
			then ui.text {
				function(): string
					return elapsed(now:get() - (props.since :: number))
				end,
			}
			else nil,
	}
end)

function M.StatusDot(props: { kind: Kind, size: number? }): Node
	local k = KINDS[props.kind]
	local size = props.size or 9
	if M.CREW then
		-- (Crew's dots hold still, each at its state's strength.)
		return ui.div { tooltip = k.long, label = k.long, crew_dot(props.kind, size) }
	end
	local dot: ContainerProps = {
		w = size,
		h = size,
		shrink = 0,
		rounded = "$radius.full",
		bg = `$zeron.status.dot.{hue(props.kind)}`,
		tooltip = k.long,
		label = k.long,
	}
	if not k.pulse then
		return ui.div(dot)
	end
	return looping(dot, function(el)
		return anime.animate(el, {
			opacity = { 1, 0.5 },
			duration = 200,
			ease = "steps(6)",
			loop = true,
			alternate = true,
			loopDelay = 800,
			frameRate = FPS,
		})
	end, 2 * (200 + 800))
end

function M.StatusTag(props: { kind: Kind }): Node
	local k = KINDS[props.kind]
	return ui.row {
		gap = "$space.1",
		items = "center",
		color = `$zeron.status.{hue(props.kind)}`,
		M.StatusDot { kind = props.kind, size = 6 },
		ui.text { locale.t(NAMES[props.kind][2]), text_size = "$font.size.xs" },
	}
end

return M
