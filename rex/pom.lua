-- pom.lua: Rex actions for the pom pomodoro timer.
--
-- Load it from ~/.config/rex/init.lua:
--
--   dofile(os.getenv("HOME") .. "/dev/pom/rex/pom.lua")
--
-- Then run `rex config reload`. Everything shows up in the command palette
-- under "Pomodoro". The timer itself runs in a pane (the `pom` binary); these
-- actions talk to it over its socket with `pom ctl --json`, and open the pane
-- when it isn't running yet.
--
-- Optional key binding, e.g.:   rex.bind("alt+cmd+p", "pom_menu")

local HOME  = os.getenv("HOME")
local POM   = HOME .. "/.cargo/bin/pom"
local LABEL = "Pomodoro"
local SHELL = "com.superlogical.terminal.shell"
local CAT   = "Pomodoro"

local PHASE = { focus = "Focus", short_break = "Short break", long_break = "Long break" }

-- ── Talking to the timer ────────────────────────────────────────────────────

-- Returns the timer's view table, or nil, an error message, and the exit code
-- (2 means the timer isn't running).
local function ctl(...)
  local argv = { POM, "ctl", "--json" }
  for _, a in ipairs({ ... }) do argv[#argv + 1] = tostring(a) end
  local r, err = rex.exec(argv, { timeout = 10 })
  if not r then return nil, "couldn't run pom: " .. tostring(err), -1 end
  if r.code == 0 then
    local v, derr = rex.json.decode(r.stdout)
    if v == nil then return nil, "bad reply from pom: " .. tostring(derr), -1 end
    return v
  end
  local msg = (r.stderr or ""):gsub("^pom: ", ""):gsub("%s+$", "")
  return nil, msg ~= "" and msg or ("pom exited with " .. r.code), r.code
end

local function clock(ms)
  local s = math.ceil(ms / 1000)
  return string.format("%02d:%02d", math.floor(s / 60), s % 60)
end

local function lower(phase) return PHASE[phase]:lower() end

local function summary(v)
  local task = v.task and (" · " .. v.task) or ""
  if v.mode == "running" then return PHASE[v.phase] .. " · " .. clock(v.remaining_ms) .. " left" .. task end
  if v.mode == "paused" then return "Paused · " .. clock(v.remaining_ms) .. " left" .. task end
  if v.mode == "complete" then return PHASE[v.phase] .. " done · " .. lower(v.next) .. " next" end
  return "Ready · " .. lower(v.next) .. " " .. math.floor(v.total_ms / 60000) .. " min" .. task
end

-- Tell the person something went wrong, in the palette they're looking at.
local function oops(msg)
  rex.ui.pick{ title = msg, items = { { id = "ok", title = "OK" } }, timeout = 30 }
end

-- ── The pane ────────────────────────────────────────────────────────────────

local function find_pane(session_id)
  local r = rex.session.list_blocks{ session_id = session_id }
  for _, b in ipairs(r and r.blocks or {}) do
    if b.label == LABEL and b.placement == "placed" then return b end
  end
end

local function wait_until_live()
  for _ = 1, 40 do
    local v = ctl("status")
    if v then return v end
    rex.exec({ "sleep", "0.1" })
  end
end

-- Show the timer: focus its pane in this session, or open one beside the
-- focused pane. Returns the timer's view once it answers.
local function show(ctx, focus)
  local v, _, code = ctl("status")
  local pane = find_pane(ctx.session_id)
  if pane then
    if focus then rex.session.focus_block{ block_id = pane.block_id } end
    if v then return v end
  end
  if code ~= 2 and v then return v end -- running in another session

  local layout = rex.layout.block{ flavor = SHELL, label = LABEL, options = { command = { POM } } }
  local ok, err
  if ctx.block_id then
    ok, err = rex.session.new_split{
      anchor_id = ctx.block_id, direction = "horizontal", side = "after",
      ratio = 0.68, focus = focus and true or false, layout = layout,
    }
  else
    ok, err = rex.session.new_window{ window_label = LABEL, focus = focus and true or false, layout = layout }
  end
  if not ok then oops("Couldn't open the timer: " .. tostring(err)); return nil end
  local live = wait_until_live()
  if not live then oops("The timer didn't start — check the Pomodoro pane") end
  return live
end

local function run(...)
  local v, err = ctl(...)
  if not v then oops(err) end
  return v
end

-- ── Questions ───────────────────────────────────────────────────────────────

local function ask_task(v, confirm)
  local text = rex.ui.input{
    title       = "What are you focusing on?",
    placeholder = "Name the task (optional)",
    value       = v and v.task or "",
    confirm     = confirm,
  }
  if text == nil then return nil end
  return (text:gsub("^%s+", ""):gsub("%s+$", ""))
end

local DURATIONS = { 5, 10, 15, 20, 25, 30, 45, 50, 60, 90 }

local function ask_minutes(title, current)
  local items = {}
  for _, m in ipairs(DURATIONS) do
    items[#items + 1] = {
      id = tostring(m), title = m .. " minutes", icon = "clock",
      detail = (m == current) and "current" or nil,
    }
  end
  local pick = rex.ui.pick{
    title = title, placeholder = "Pick or type minutes", items = items,
    allow_other = true, confirm = "Use",
  }
  if pick == nil then return nil end
  local n = tonumber(type(pick) == "table" and pick.text or pick)
  if not n or n < 1 or n > 240 or n ~= math.floor(n) then
    oops("Minutes must be a whole number from 1 to 240")
    return nil
  end
  return n
end

local function start_focus(ctx, v, minutes)
  local m = minutes or v.config.focus
  local task = ask_task(v, "Start " .. m .. "-minute focus")
  if task == nil then return end
  if task ~= "" then run("task", task) end
  run("start", "focus", "-m", m)
end

local function settings(ctx)
  while true do
    local v = ctl("status")
    if not v then return end
    local c = v.config
    local onoff = function(b) return b and "on" or "off" end
    local id = rex.ui.pick{
      title = "Pomodoro settings",
      placeholder = "Choose a setting",
      items = {
        { id = "focus",  title = "Focus length",        detail = c.focus .. " min",       icon = "clock" },
        { id = "short",  title = "Short break",         detail = c.short_break .. " min", icon = "clock" },
        { id = "long",   title = "Long break",          detail = c.long_break .. " min",  icon = "clock" },
        { id = "every",  title = "Long break every",    detail = c.long_every .. " focus sessions", icon = "star" },
        { id = "ab",     title = "Auto-start breaks",   detail = onoff(c.auto_start_breaks), icon = "gear" },
        { id = "af",     title = "Auto-start focus",    detail = onoff(c.auto_start_focus),  icon = "gear" },
      },
      confirm = "Change",
    }
    if id == nil then return end
    if id == "focus" then
      local n = ask_minutes("Focus length", c.focus); if n then run("config", "--focus", n) end
    elseif id == "short" then
      local n = ask_minutes("Short break length", c.short_break); if n then run("config", "--short", n) end
    elseif id == "long" then
      local n = ask_minutes("Long break length", c.long_break); if n then run("config", "--long", n) end
    elseif id == "every" then
      local items = {}
      for k = 2, 6 do items[#items + 1] = { id = tostring(k), title = "Every " .. k .. " focus sessions", detail = (k == c.long_every) and "current" or nil } end
      local k = rex.ui.pick{ title = "Long break after", items = items }
      if k then run("config", "--every", k) end
    elseif id == "ab" then
      run("config", "--auto-breaks", tostring(not c.auto_start_breaks))
    elseif id == "af" then
      run("config", "--auto-focus", tostring(not c.auto_start_focus))
    end
  end
end

-- ── The menu ────────────────────────────────────────────────────────────────

local function menu_items(v)
  local items = {}
  local function add(id, title, subtitle, icon, detail)
    items[#items + 1] = { id = id, title = title, subtitle = subtitle, icon = icon, detail = detail }
  end
  local c = v.config
  if v.mode == "running" then
    add("pause", "Pause", PHASE[v.phase] .. " · " .. clock(v.remaining_ms) .. " left", "clock", "space")
    add("extend1", "One more minute", nil, "plus", "+")
    add("extend5", "Five more minutes", nil, "plus")
    add("skip", "Skip to " .. lower(v["then"]), "Ends this " .. lower(v.phase) .. " now; it won't count", "link", "n")
    add("stop", "Stop", "Abandon this " .. lower(v.phase) .. "; it won't count", "tag", "s")
  elseif v.mode == "paused" then
    add("resume", "Resume", PHASE[v.phase] .. " · " .. clock(v.remaining_ms) .. " left", "clock", "space")
    add("skip", "Skip to " .. lower(v["then"]), nil, "link", "n")
    add("stop", "Stop", "Abandon this " .. lower(v.phase) .. "; it won't count", "tag", "s")
  else
    local mins = c[v.next == "focus" and "focus" or v.next]
    add("next", "Start " .. lower(v.next), mins .. " minutes", "star", "space")
    if v.next ~= "focus" then add("focus", "Focus instead…", c.focus .. " minutes", "clock", "f") end
    if v.next == "focus" then add("focus", "Focus on a task…", c.focus .. " minutes", "clock", "f") end
    if v.next ~= "short_break" then add("short", "Short break", c.short_break .. " minutes", "clock", "b") end
    if v.next ~= "long_break" then add("long", "Long break", c.long_break .. " minutes", "clock") end
    add("custom", "Focus for…", "Pick a length", "clock")
    if v.mode == "complete" then add("dismiss", "Dismiss", nil, "tag") end
  end
  add("task", v.task and "Change task…" or "Set task…", v.task, "document", "t")
  if v.task then add("cleartask", "Clear task", nil, "document") end
  add("show", "Show timer", nil, "terminal")
  add("settings", "Settings…", c.focus .. " / " .. c.short_break .. " / " .. c.long_break .. " min", "gear")
  return items
end

local function menu(ctx)
  local v, err, code = ctl("status")
  if not v and code ~= 2 then oops(err); return end
  if not v then
    local pick = rex.ui.pick{
      title = "Pomodoro",
      items = {
        { id = "open_focus", title = "Start focusing", subtitle = "Opens the timer beside this pane", icon = "star" },
        { id = "open", title = "Open timer", icon = "terminal" },
      },
    }
    if pick == nil then return end
    v = show(ctx, false)
    if v and pick == "open_focus" then start_focus(ctx, v) end
    return
  end

  local id = rex.ui.pick{
    title = summary(v), placeholder = "Pomodoro", items = menu_items(v), confirm = "Go",
  }
  if id == nil then return end
  if     id == "pause"     then run("pause")
  elseif id == "resume"    then run("resume")
  elseif id == "extend1"   then run("extend", 1)
  elseif id == "extend5"   then run("extend", 5)
  elseif id == "skip"      then run("skip")
  elseif id == "stop"      then run("stop")
  elseif id == "dismiss"   then run("stop")
  elseif id == "next"      then
    if v.next == "focus" then start_focus(ctx, v) else run("start") end
  elseif id == "focus"     then start_focus(ctx, v)
  elseif id == "short"     then run("start", "short")
  elseif id == "long"      then run("start", "long")
  elseif id == "custom"    then
    local n = ask_minutes("Focus for how long?", v.config.focus)
    if n then start_focus(ctx, v, n) end
  elseif id == "task"      then
    local t = ask_task(v, "Set task")
    if t ~= nil then if t == "" then run("task", "--clear") else run("task", t) end end
  elseif id == "cleartask" then run("task", "--clear")
  elseif id == "show"      then show(ctx, true)
  elseif id == "settings"  then settings(ctx)
  end
end

-- ── Actions ─────────────────────────────────────────────────────────────────

rex.action{
  name = "pom_menu", title = "Pomodoro…", category = CAT,
  description = "Start, pause, skip or stop a pomodoro, take a break, or change settings.",
  keywords = "pomodoro timer focus break tomato",
  run = function(ctx) menu(ctx) end,
}

rex.action{
  name = "pom_start", title = "Pomodoro: Start Focus…", category = CAT,
  keywords = "pomodoro timer focus begin",
  run = function(ctx)
    local v = show(ctx, false)
    if not v then return end
    if v.mode == "running" or v.mode == "paused" then
      oops(PHASE[v.phase] .. " is already in progress — stop it first")
      return
    end
    start_focus(ctx, v)
  end,
}

rex.action{
  name = "pom_toggle", title = "Pomodoro: Pause / Resume", category = CAT,
  keywords = "pomodoro timer pause resume continue",
  run = function(ctx)
    local v = show(ctx, false)
    if v then run("toggle") end
  end,
}

rex.action{
  name = "pom_break", title = "Pomodoro: Take a Break", category = CAT,
  keywords = "pomodoro timer break rest",
  run = function(ctx)
    local v = show(ctx, false)
    if not v then return end
    if v.mode == "running" or v.mode == "paused" then
      if v.phase ~= "focus" then return end -- already on a break
      run("skip")
      v = ctl("status")
      if not v then return end
    end
    run("start", v.next ~= "focus" and v.next or "short_break")
  end,
}

rex.action{
  name = "pom_stop", title = "Pomodoro: Stop", category = CAT,
  keywords = "pomodoro timer stop cancel abandon",
  run = function(ctx)
    local v = ctl("status")
    if not v or v.mode == "idle" then return end
    local ok = rex.ui.pick{
      title = "Stop this " .. lower(v.phase) .. "? It won't count.",
      items = { { id = "stop", title = "Stop", icon = "tag" }, { id = "keep", title = "Keep going", icon = "clock" } },
    }
    if ok == "stop" then run("stop") end
  end,
}

rex.action{
  name = "pom_task", title = "Pomodoro: Set Task…", category = CAT,
  keywords = "pomodoro timer task name label",
  run = function(ctx)
    local v = ctl("status")
    if not v then return end
    local t = ask_task(v, "Set task")
    if t == nil then return end
    if t == "" then run("task", "--clear") else run("task", t) end
  end,
}

rex.action{
  name = "pom_show", title = "Pomodoro: Show Timer", category = CAT,
  keywords = "pomodoro timer open show pane",
  run = function(ctx) show(ctx, true) end,
}

rex.action{
  name = "pom_settings", title = "Pomodoro: Settings…", category = CAT,
  keywords = "pomodoro timer settings durations configure",
  run = function(ctx) if show(ctx, false) then settings(ctx) end end,
}
