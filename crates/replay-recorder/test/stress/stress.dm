// A load for timing the recorder, not for checking what it writes. One player
// with the largest lists a live round has shown (466 screen objs, 5,000
// listed images), plus what a live round does every tick that the lists
// alone do not: objs change their look, objs get deleted and made, chains
// loop. run_stress.ps1 runs it and prints what replay-dump stats says about
// the tick costs. Nothing here uses rand(), so two runs write the same
// records, and the per-kind record counts and bytes are a check that a
// recorder change did not change the file.

#define PASSES 600
#define IMAGES 5000
#define SCREEN_OBJS 466
#define ANIMATED 200
#define CHANGED_OBJS 200
#define CHANGED_IMAGES 50
#define CHURN 10
// carry a particle set and move every pass, so the recorder writes the set out
// again for each of them every tick
#ifndef PARTICLE_MOVERS
#define PARTICLE_MOVERS 50
#endif

/world
	fps = 20
	view = 7
	icon_size = 32
	maxx = 40
	maxy = 40
	maxz = 1
	turf = /turf/floor
	mob = /mob/player

/turf/floor
	icon = 'floor.dmi'
	icon_state = "floor"

/obj/thing
	icon = 'thing.dmi'
	icon_state = "arrow"

/mob/player
	icon = 'thing.dmi'
	icon_state = "mob"

/particles/stress
	count = 30
	spawning = 3
	icon = 'thing.dmi'
	icon_state = "mark"
	velocity = generator("box", list(-1, 1), list(1, 2))
	drift = generator("sphere", 0, 0.5)
	gradient = list(0, "#ffffff", 1, "#ff0000")
	color_change = 0.05

var/list/images = list()
var/list/movers = list()
var/list/changed_objs = list()
var/list/churn = list()
var/image/spare

/proc/cell(i, row)
	return locate(1 + i % world.maxx, row + i / world.maxx, 1)

/world/New()
	..()
	fdel("stress.replay")
	for(var/i in 0 to CHANGED_OBJS - 1)
		changed_objs += new /obj/thing(cell(i, 1))
	for(var/i in 0 to ANIMATED - 1)
		var/obj/thing/O = new(cell(i, 10))
		animate(O, alpha = 100, time = 10, loop = -1)
		animate(alpha = 255, time = 10)
	for(var/i in 0 to IMAGES - 1)
		images += image('thing.dmi', cell(i, 20), "mark")
	spare = image('thing.dmi', locate(1, 1, 1), "mark")
	for(var/i in 0 to PARTICLE_MOVERS - 1)
		var/obj/thing/O = new(cell(i, 35))
		O.particles = new /particles/stress
		movers += O

/mob/player/Login()
	..()
	loc = locate(20, 20, 1)
	for(var/i in 0 to SCREEN_OBJS - 1)
		var/obj/thing/O = new
		O.screen_loc = "[1 + i % 15],[1 + i / 15]"
		client.screen += O
	client.images += images
	spawn(5)
		load(client)

/proc/load(client/C)
	var/error = replay_recorder_start("stress.replay", "", "", "", "")
	if(error)
		world.log << "STRESS START FAILED: [error]"
		return
	world.log << "STRESS recording"
	for(var/pass in 1 to PASSES)
		sleep(1)
		var/state = (pass % 2) ? "mark" : "flash"
		for(var/i in 0 to CHANGED_IMAGES - 1)
			var/image/I = images[1 + ((pass - 1) * CHANGED_IMAGES + i) % IMAGES]
			I.icon_state = state
		for(var/obj/thing/O in changed_objs)
			O.icon_state = state
		for(var/obj/thing/O in churn)
			del(O)
		churn.Cut()
		for(var/i in 0 to CHURN - 1)
			churn += new /obj/thing(cell(pass + i, 30))
		for(var/i in 1 to movers.len)
			var/obj/thing/O = movers[i]
			O.loc = cell(pass + i, 35)
		if(pass % 5 == 0)
			var/at = 1 + (pass / 5 - 1) % IMAGES
			var/image/out = images[at]
			C.images -= out
			C.images += spare
			images[at] = spare
			spare = out
	error = replay_recorder_stop()
	world.log << "STRESS stopped [error]"
	var/list/status = replay_recorder_status()
	world.log << "STRESS atom ticks: [status["atom_hook_ticks"]] read the noted slots, [status["atom_sweep_ticks"]] read every slot"
	world.log << "STRESS atoms skipped: [status["atoms_skipped"]]"

/world/Del()
	replay_recorder_stop()
	..()
