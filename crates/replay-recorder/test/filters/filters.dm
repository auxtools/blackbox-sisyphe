// One obj on a floor for each way a filter can be set, so a viewer's filters
// can be checked against another viewer's on kinds a real round never uses
// (motion, radial and angular blur, bloom, MASK_SWAP), and on the variants
// each kind has. Every obj is the same asymmetric arrow, 3 tiles from the next
// so a filter's growth does not reach its neighbor. Nobody connects.
// check_demo.ps1 -Scene filters records it and compares viewers.
//
// filters.json names each case's tile, from 1: where to look when two pictures
// differ.

/world
	fps = 20
	icon_size = 32
	maxx = 25
	maxy = 18
	maxz = 1
	turf = /turf/floor

/turf/floor
	icon = 'floor.dmi'
	icon_state = "floor"

/obj/thing
	icon = 'thing.dmi'
	icon_state = "arrow"

var/placed = 0
var/list/facts = list()

// the next free tile, 8 to a row
/proc/spot()
	var/n = placed++
	return locate(2 + 3 * (n % 8), 2 + 3 * round(n / 8), 1)

/proc/wear(name, list/worn, state = "arrow")
	var/turf/at = spot()
	var/obj/thing/thing = new(at)
	thing.icon_state = state
	thing.filters = worn
	facts[name] = list("x" = at.x, "y" = at.y)
	return thing

// an obj nobody sees, only what a filter reads: its name starts with * so
// it is not drawn in place
/proc/hidden(name, state)
	var/turf/at = spot()
	var/obj/thing/thing = new(at)
	thing.icon_state = state
	thing.render_target = name
	facts[name] = list("x" = at.x, "y" = at.y)

/proc/build_scene()
	var/icon/mask = icon('thing.dmi', "mob")
	var/icon/mark = icon('thing.dmi', "mark")

	wear("blur", list(filter(type = "blur", size = 3)))
	wear("blur_split", list(filter(type = "blur", size = 9)))
	wear("outline", list(filter(type = "outline", size = 2, color = "#ff0000")))
	wear("outline_sharp", list(filter(type = "outline", size = 3, color = "#00ff00", flags = OUTLINE_SHARP)))
	wear("outline_square", list(filter(type = "outline", size = 3, color = "#0000ff", flags = OUTLINE_SQUARE)))
	wear("outline_inverse", list(filter(type = "outline", size = -2, color = "#ff00ff")))
	wear("drop_shadow", list(filter(type = "drop_shadow", x = 2, y = -2, size = 2, color = "#000000aa")))
	wear("drop_shadow_inner", list(filter(type = "drop_shadow", x = 1, y = 1, size = -3, color = "#ff0000cc")))
	wear("drop_shadow_offset", list(filter(type = "drop_shadow", x = 3, y = 0, size = 2, offset = 2, color = "#0000ffaa")))
	wear("bloom", list(filter(type = "bloom", threshold = "#808080", size = 3, offset = 2, alpha = 200)))
	wear("motion_blur", list(filter(type = "motion_blur", x = 4, y = 2)))
	wear("motion_blur_split", list(filter(type = "motion_blur", x = 8, y = -3)))
	wear("radial_blur", list(filter(type = "radial_blur", size = 0.05, x = 2, y = 0)))
	wear("angular_blur", list(filter(type = "angular_blur", size = 2, x = 0, y = 0)))
	wear("wave", list(filter(type = "wave", x = 1, y = 0, size = 2, offset = 0.3)))
	wear("wave_sideways", list(filter(type = "wave", x = 1, y = 1, size = 2, offset = 0.2, flags = WAVE_SIDEWAYS)))
	wear("wave_bounded", list(filter(type = "wave", x = 0, y = 1, size = 3, offset = 0.6, flags = WAVE_BOUNDED)))
	wear("wave_batch", list(filter(type = "wave", x = 1, y = 0, size = 2), filter(type = "wave", x = 0, y = 1, size = 1.5, offset = 0.5), filter(type = "wave", x = 1, y = 1, size = 1, offset = 0.25)))
	wear("ripple", list(filter(type = "ripple", size = 3, repeat = 4, radius = 4, falloff = 1)))
	wear("ripple_bounded", list(filter(type = "ripple", size = 2, repeat = 5, radius = 2, falloff = 0.5, flags = WAVE_BOUNDED)))
	wear("rays", list(filter(type = "rays", size = 20, color = "#ff8000", offset = 3, density = 10, threshold = 0.3, factor = 0.5)))
	wear("rays_overlay", list(filter(type = "rays", size = 24, color = "#80ff00", offset = 1, density = 12, threshold = 0.2, flags = FILTER_OVERLAY)))
	wear("rays_underlay", list(filter(type = "rays", size = 24, color = "#0080ff", offset = 2, density = 8, threshold = 0.4, flags = FILTER_UNDERLAY)))
	wear("displace", list(filter(type = "displace", size = 3, icon = mark)))
	wear("alpha", list(filter(type = "alpha", icon = mask)))
	wear("alpha_inverse", list(filter(type = "alpha", icon = mask, flags = MASK_INVERSE)))
	wear("alpha_swap", list(filter(type = "alpha", icon = mask, x = 3, y = 2, flags = MASK_SWAP)))
	wear("layer", list(filter(type = "layer", icon = mark, x = 4, y = 4)))
	wear("layer_color", list(filter(type = "layer", icon = mark, x = -3, y = 3, color = "#80ff80", blend_mode = BLEND_ADD)))
	wear("layer_transform", list(filter(type = "layer", icon = mark, transform = turn(matrix(), 30), blend_mode = BLEND_MULTIPLY)))
	wear("layer_underlay", list(filter(type = "layer", icon = mark, x = 5, y = -5, flags = FILTER_UNDERLAY)))
	wear("color", list(filter(type = "color", color = list(0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0.1, 0, 0, 0))))
	wear("color_hsv", list(filter(type = "color", color = list(1, 0, 0, 0, 1, 0, 0, 0, 1, 0.15, 0, 0), space = FILTER_COLOR_HSV)))
	wear("color_hsl", list(filter(type = "color", color = list(1, 0, 0, 0, 1, 0, 0, 0, 1, 0.2, 0.1, 0), space = FILTER_COLOR_HSL)))
	wear("color_hcy", list(filter(type = "color", color = list(1, 0, 0, 0, 1, 0, 0, 0, 1, 0.1, 0.1, 0.1), space = FILTER_COLOR_HCY)))

	// filters that read a render target
	hidden("*mask_source", "mob")
	hidden("*map_source", "mark")
	hidden("*layer_source", "mark")
	wear("alpha_target", list(filter(type = "alpha", render_source = "*mask_source")))
	wear("alpha_swap_target", list(filter(type = "alpha", render_source = "*mask_source", flags = MASK_SWAP)))
	wear("displace_target", list(filter(type = "displace", render_source = "*map_source", size = 4)))
	wear("layer_target", list(filter(type = "layer", render_source = "*layer_source", x = 6, y = -6)))

	// a filter on a thing that mixes filters of its own with a color and an alpha
	var/obj/thing/tinted = wear("tinted_shadow", list(filter(type = "drop_shadow", x = 2, y = -2, size = 2, color = "#000000cc")))
	tinted.color = "#ff8080"
	tinted.alpha = 160

	// a relay with a filter, which filters a copy of its target
	var/turf/source_at = spot()
	var/obj/thing/source = new(source_at)
	source.render_target = "relay_source"
	var/turf/relay_at = spot()
	var/obj/thing/relay = new(relay_at)
	relay.icon = null
	relay.render_source = "relay_source"
	relay.filters = list(filter(type = "wave", x = 1, y = 0, size = 3))
	facts["relay"] = list("x" = relay_at.x, "y" = relay_at.y)

	// a KEEP_TOGETHER group with filters on the whole, and the owner's tint
	var/obj/thing/group = wear("group", list(filter(type = "outline", size = 2, color = "#ff00ff")))
	group.appearance_flags |= KEEP_TOGETHER
	group.color = "#80c0ff"
	var/mutable_appearance/over = new
	over.icon = 'thing.dmi'
	over.icon_state = "mark"
	over.pixel_x = 12
	over.pixel_y = 12
	group.overlays += over

	// filters animate() moves, for the fixture's later ticks
	var/obj/thing/waving = wear("anim_wave", list(filter(type = "wave", x = 1, y = 0, size = 3, offset = 0)))
	var/obj/thing/outlined = wear("anim_outline", list(filter(type = "outline", size = 1, color = "#ff0000")))
	return list(waving, outlined)

/world/New()
	..()
	spawn(1)
		run_fixture()
		text2file(json_encode(facts), "filters.json")
		world.log << "FILTERS DONE"
		del(world)

/world/Del()
	replay_recorder_stop()
	..()

/proc/run_fixture()
	var/list/moving = build_scene()
	var/obj/thing/waving = moving[1]
	var/obj/thing/outlined = moving[2]

	fdel("filters.replay")
	var/error = replay_recorder_start("filters.replay", icon_pack = "")
	if(error)
		world.log << "FILTERS START FAILED: [error]"
		return
	for(var/tick in 1 to 12)
		if(tick == 6)
			animate(waving.filters[1], offset = 1, time = 10)
			animate(outlined.filters[1], size = 3, color = "#0000ff", time = 10)
			facts["animated_at"] = world.time
		sleep(world.tick_lag)
	replay_recorder_stop()
