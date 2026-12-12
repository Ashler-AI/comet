export type Props = {
	label: (string | Message | () -> string?)?,
	hue: (string | () -> string?)?,
	size: number?,
	inside: Node?,
	src: (string | () -> string?)?,
	emoji: (string | () -> string?)?,
	project: (string | () -> string?)?,
}

local control = require("@self/control")

local function corner(size: number): string
	return if size >= 56 then "$radius.xl" elseif size >= 32 then "$radius.md" else "$radius.sm"
end

local EMOJI = 0.62
local EMOJI_SMALL = 0.8
local WASH = 0.22

local function read(v: (string | () -> string?)?): string?
	if type(v) == "function" then
		return v()
	end
	return v :: string?
end

-- Crew (docs/crew/zgx-thin-port.md, "Crew's look"): a project's initial as
-- Crew's desktop draws it (crates/ui shell/project_icon.rs `monogram`): in
-- its hue's tone at 85%, mono and medium, 9 points, on an 8% wash of the
-- same tone, a little inside the tile's box (13 of a row's 16), corners 3.
-- Its tones are Crew's (the dark scheme's, the light's) for the hues Crew
-- picks from; another hue, chosen in the picker, takes the palette's 300
-- and 600.
local CREW = ui.shared("crew", false):peek() == true
local CREW_TONES: { [string]: { string } } = {
	gray = { "#94a3b8", "#475569" },
	blue = { "#93c5fd", "#2563eb" },
	violet = { "#c4b5fd", "#7c3aed" },
	rose = { "#fda4af", "#be123c" },
	amber = { "#fcd34d", "#a16207" },
	emerald = { "#6ee7b7", "#047857" },
	teal = { "#5eead4", "#0f766e" },
	orange = { "#fdba74", "#c2410c" },
}
-- A hue's tone in the scheme shown (`zeron.files.icons`: 1 in light).
local function crew_tone(hue: string?): string
	local light = ui.theme.get("zeron.files.icons") == 1
	local tones = if hue then CREW_TONES[hue] else nil
	if tones then
		return ui.raw(if light then tones[2] else tones[1], "Crew's project monogram palette")
	end
	if hue then
		return if light then `$palette.{hue}.600` else `$palette.{hue}.300`
	end
	return "$text.secondary"
end

local function tile(props: Props): Node
	local size = props.size or 18
	local radius = corner(size)
	local function artwork(): Node
		return ui.div {
			w = size,
			h = size,
			shrink = 0,
			rounded = radius,
			overflow = "hidden",
			ui.image {
				src = if type(props.src) == "function"
					then function(): string
						return (props.src :: () -> string?)() or ""
					end
					else props.src :: string,
				w_full = true,
				h_full = true,
				fit = "contain",
			},
		}
	end
	local function emoji(): Node
		local hue = props.hue
		return ui.div {
			w = size,
			h = size,
			shrink = 0,
			rounded = radius,
			overflow = "hidden",
			relative = true,
			items = "center",
			justify = "center",
			bg = "$zeron.secondary.bg",
			ui.div {
				absolute = true,
				left = 0,
				top = 0,
				w = size,
				h = size,
				bg = if type(hue) == "function"
					then function(): string
						local h = hue()
						return if h then `$palette.{h}.500` else "#00000000"
					end
					elseif hue then `$palette.{hue}.500`
					else "#00000000",
				opacity = WASH,
			},
			ui.text {
				if type(props.emoji) == "function"
					then function(): string
						return (props.emoji :: () -> string?)() or ""
					end
					else props.emoji :: string,
				text_size = ui.raw(math.floor(size * (if size < 32 then EMOJI_SMALL else EMOJI) + 0.5), "an emoji's glyph, in proportion to its tile"),
				line_height = size,
				h = size,
				align = "center",
				aria_hidden = true,
			},
		}
	end
	local function hued(): Node
		local hue = props.hue
		local function initial(): string
			local name = control.text(props.label) or ""
			local first = string.match(name, "^" .. utf8.charpattern) or ""
			return string.upper(first)
		end
		if CREW then
			local inner = if size >= 32 then size else math.floor(size * 13 / 16 + 0.5)
			local function tone(): string
				return crew_tone(read(hue))
			end
			return ui.div {
				w = size,
				h = size,
				shrink = 0,
				items = "center",
				justify = "center",
				ui.div {
					w = inner,
					h = inner,
					shrink = 0,
					relative = true,
					overflow = "hidden",
					rounded = if inner >= 32 then corner(inner) else ui.raw(3, "Crew's monogram corner"),
					items = "center",
					justify = "center",
					ui.div { absolute = true, left = 0, top = 0, w = inner, h = inner, bg = tone, opacity = 0.08 },
					ui.div {
						color = tone,
						opacity = 0.85,
						props.inside or ui.text {
							if type(props.label) == "function" or control.is_message(props.label) then initial else initial(),
							font = "$font.mono",
							weight = "$font.weight.medium",
							text_size = if inner >= 32
								then ui.raw(math.floor(inner * 0.46 + 0.5), "a big tile's initial, in proportion to it")
								else ui.raw(9, "Crew's monogram letter"),
							line_height = inner,
						},
					},
				},
			}
		end
		return ui.div {
			w = size,
			h = size,
			shrink = 0,
			rounded = radius,
			bg = if type(hue) == "function"
				then function(): string
					local h = hue()
					return if h then `$palette.{h}.500` else "$zeron.secondary.bg"
				end
				elseif hue then `$palette.{hue}.500`
				else "$zeron.secondary.bg",
			color = if type(hue) == "function"
				then function(): string
					local h = hue()
					return if h then `$palette.{h}.50` else "$text.secondary"
				end
				elseif hue then `$palette.{hue}.50`
				else "$text.secondary",
			items = "center",
			justify = "center",
			props.inside or ui.text {
				if type(props.label) == "function" or control.is_message(props.label) then initial else initial(),
				text_size = if size >= 32
					then ui.raw(math.floor(size * 0.46 + 0.5), "a big tile's initial, in proportion to it")
					else "$font.size.xs",
				weight = "$font.weight.semibold",
			},
		}
	end
	local src, glyph = props.src, props.emoji
	if type(src) == "function" or type(glyph) == "function" then
		return ui.switch(function(): string
			local s, e = read(src), read(glyph)
			return if s and s ~= "" then "artwork" elseif e and e ~= "" then "emoji" else "hued"
		end, {
			artwork = if src then artwork() else ui.div {},
			emoji = if glyph then emoji() else ui.div {},
			hued = hued(),
		})
	end
	if src and src ~= "" then
		return artwork()
	end
	if glyph and glyph ~= "" then
		return emoji()
	end
	return hued()
end

return function(props: Props): Node
	local project = props.project
	if project == nil then
		return tile(props)
	end
	local size = props.size or 18
	return ui.div {
		w = size,
		h = size,
		shrink = 0,
		provide = {
			project = if type(project) == "function"
				then ui.computed(function(): string?
					return (project :: () -> string?)()
				end)
				else project,
		},
		ui.div {
			class = "project-icon",
			w = size,
			h = size,
			shrink = 0,
			tile(props),
		},
	}
end
