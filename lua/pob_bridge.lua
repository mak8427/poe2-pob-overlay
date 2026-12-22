-- pob-mcp Lua bridge
--
-- Drives Path of Building headlessly over a newline-delimited JSON-RPC
-- protocol on stdin/stdout, so the pob-mcp Python MCP server can load,
-- inspect, and mutate a build using PoB's own calculation engine.
--
-- Run as:  luajit <this-file's-absolute-path>  (with CWD set to <pob-install>/src)
--
-- Forked from src/HeadlessWrapper.lua (MIT-licensed, see LICENSE.md in the
-- PathOfBuilding-PoE2 repo) rather than depending on it, since release
-- installs exclude that file (manifest.cfg's [program] exclude-files).
-- Differences from the original:
--   * stdout is reserved for JSON-RPC frames; ConPrintf/print go to stderr.
--   * Deflate/Inflate are real (LuaJIT FFI + zlib, raw deflate/wbits=-15)
--     instead of no-op stubs -- Timeless Jewel data and build import/export
--     codes both depend on them.
--   * continuousIntegrationMode is left off, so ModCache.lua loads normally
--     (the original skips it for mod-parsing test isolation).
--   * Adds the JSON-RPC request loop and RPC method table at the bottom.

-- Resolve our own directory so we can dofile() our sibling json.lua
-- regardless of the process's current working directory (which must be
-- <pob-install>/src for Launch.lua's own relative dofile()s to resolve).
local scriptPath = (arg and arg[0]) or "pob_bridge.lua"
local scriptDir = scriptPath:match("^(.*)[/\\][^/\\]*$") or "."
local json = dofile(scriptDir .. "/json.lua")
math.randomseed(os.time() + math.floor(os.clock() * 1000000))

-- ===========================================================================
-- Protocol-safe output: keep stdout exclusively for JSON-RPC frames.
-- ===========================================================================

local function stderrPrint(...)
	local n = select("#", ...)
	local parts = {}
	for i = 1, n do
		parts[i] = tostring((select(i, ...)))
	end
	io.stderr:write(table.concat(parts, "\t"), "\n")
end
_G.print = stderrPrint

local function writeFrame(obj)
	io.stdout:write(json.encode(obj) .. "\n")
	io.stdout:flush()
end

-- ===========================================================================
-- Callbacks (identical to HeadlessWrapper.lua)
-- ===========================================================================

local callbackTable = { }
local mainObject
function runCallback(name, ...)
	if callbackTable[name] then
		return callbackTable[name](...)
	elseif mainObject and mainObject[name] then
		return mainObject[name](mainObject, ...)
	end
end
function SetCallback(name, func)
	callbackTable[name] = func
end
function GetCallback(name)
	return callbackTable[name]
end
function SetMainObject(obj)
	mainObject = obj
end

-- ===========================================================================
-- Image handles (identical to HeadlessWrapper.lua)
-- ===========================================================================

local imageHandleClass = { }
imageHandleClass.__index = imageHandleClass
function NewImageHandle()
	return setmetatable({ }, imageHandleClass)
end
function imageHandleClass:Load(fileName, ...)
	self.valid = true
end
function imageHandleClass:Unload()
	self.valid = false
end
function imageHandleClass:IsValid()
	return self.valid
end
function imageHandleClass:SetLoadingPriority(pri) end
function imageHandleClass:ImageSize()
	return 1, 1
end

-- ===========================================================================
-- Rendering / input / misc host stubs (identical to HeadlessWrapper.lua)
-- ===========================================================================

function RenderInit(flag, ...) end
function GetScreenSize()
	return 1920, 1080
end
function GetScreenScale()
	return 1
end
function GetVirtualScreenSize()
	return GetScreenSize()
end
function GetDPIScaleOverridePercent()
	return 1
end
function SetDPIScaleOverridePercent(scale) end
function SetClearColor(r, g, b, a) end
function SetDrawLayer(layer, subLayer) end
function SetViewport(x, y, width, height) end
function SetDrawColor(r, g, b, a) end
function GetDrawColor(r, g, b, a) end
function DrawImage(imgHandle, left, top, width, height, tcLeft, tcTop, tcRight, tcBottom) end
function DrawImageQuad(imageHandle, x1, y1, x2, y2, x3, y3, x4, y4, s1, t1, s2, t2, s3, t3, s4, t4) end
function DrawString(left, top, align, height, font, text) end
function DrawStringWidth(height, font, text)
	return 1
end
function DrawStringCursorIndex(height, font, text, cursorX, cursorY)
	return 0
end
function StripEscapes(text)
	return text:gsub("%^%d",""):gsub("%^x%x%x%x%x%x%x","")
end
function GetAsyncCount()
	return 0
end
function NewFileSearch() end
function SetWindowTitle(title) end
function GetCursorPos()
	return 0, 0
end
function SetCursorPos(x, y) end
function ShowCursor(doShow) end
function IsKeyDown(keyName) end
function Copy(text) end
function Paste() end
function GetTime()
	return 0
end
function GetScriptPath()
	return ""
end
function GetRuntimePath()
	return ""
end
function GetUserPath()
	return ""
end
function MakeDir(path) end
function RemoveDir(path) end
function SetWorkDir(path) end
function GetWorkDir()
	return ""
end
function LaunchSubScript(scriptText, funcList, subList, ...) end
function AbortSubScript(ssID) end
function IsSubScriptRunning(ssID) end
local origLoadfile = loadfile
function loadfile(fileName, ...)
	if type(fileName) == "string" then
		local f = io.open(fileName, "rb")
		if f then
			local first = f:read(2)
			if first == "#@" then
				local rest = f:read("*a") or ""
				f:close()
				return loadstring("--" .. rest, "@" .. fileName)
			end
			f:close()
		end
	end
	return origLoadfile(fileName, ...)
end
function dofile(fileName)
	local func, err = loadfile(fileName)
	if not func then
		error(err, 0)
	end
	return func()
end

function LoadModule(fileName, ...)
	if not fileName:match("%.lua") then
		fileName = fileName .. ".lua"
	end
	local func, err = loadfile(fileName)
	if func then
		return func(...)
	else
		error("LoadModule() error loading '"..fileName.."': "..err)
	end
end
function PLoadModule(fileName, ...)
	if not fileName:match("%.lua") then
		fileName = fileName .. ".lua"
	end
	local func, err = loadfile(fileName)
	if func then
		return PCall(func, ...)
	else
		error("PLoadModule() error loading '"..fileName.."': "..err)
	end
end
function PCall(func, ...)
	local ret = { pcall(func, ...) }
	if ret[1] then
		table.remove(ret, 1)
		return nil, unpack(ret)
	else
		return ret[2]
	end
end
function ConPrintf(fmt, ...)
	stderrPrint(string.format(fmt, ...))
end
function ConPrintTable(tbl, noRecurse) end
function ConExecute(cmd) end
function ConClear() end
function SpawnProcess(cmdName, args) end
function OpenURL(url) end
function SetProfiling(isEnabled) end
function Restart() end
function Exit() end
function TakeScreenshot() end

---@return string? provider
---@return string? version
---@return number? status
function GetCloudProvider(fullPath)
	return nil, nil, nil
end

local l_require = require
function require(name)
	-- Hack to stop it looking for lcurl, which we don't really need
	if name == "lcurl.safe" then
		return
	end
	return l_require(name)
end

-- ===========================================================================
-- Real Deflate/Inflate via LuaJIT FFI + zlib (raw deflate, wbits=-15).
--
-- Needed for: build import/export codes (paste-code and share-code flows)
-- and Timeless Jewel lookup tables (src/Modules/DataLegionLookUpTableHelper.lua),
-- both of which use the host Deflate/Inflate functions PoB expects the native
-- runtime to provide. Falls back to a no-op ("") on failure, same as the
-- stubbed original, so startup never crashes if zlib can't be found --
-- callers that need it (load_build_code/save_build_code) check for an empty
-- result and raise a clear RPC error instead.
-- ===========================================================================

local ffiOk, ffi = pcall(require, "ffi")
local zlib

if ffiOk then
	ffi.cdef[[
	typedef struct pob_mcp_z_stream {
		const uint8_t *next_in;
		unsigned int  avail_in;
		unsigned long total_in;
		uint8_t       *next_out;
		unsigned int  avail_out;
		unsigned long total_out;
		const char    *msg;
		void          *state;
		void          *zalloc;
		void          *zfree;
		void          *opaque;
		int            data_type;
		unsigned long  adler;
		unsigned long  reserved;
	} pob_mcp_z_stream;

	int deflateInit2_(pob_mcp_z_stream *strm, int level, int method, int windowBits, int memLevel, int strategy, const char *version, int stream_size);
	int deflate(pob_mcp_z_stream *strm, int flush);
	int deflateEnd(pob_mcp_z_stream *strm);
	int inflateInit2_(pob_mcp_z_stream *strm, int windowBits, const char *version, int stream_size);
	int inflate(pob_mcp_z_stream *strm, int flush);
	int inflateEnd(pob_mcp_z_stream *strm);
	]]

	local function loadZlib()
		local candidates = { }
		local explicit = os.getenv("POB_MCP_ZLIB_PATH")
		if explicit then
			candidates[#candidates + 1] = explicit
		end
		-- Bundled with every Windows PoB install/checkout, relative to CWD == <pob-install>/src
		candidates[#candidates + 1] = "../runtime/zlib1.dll"
		candidates[#candidates + 1] = "zlib1"
		candidates[#candidates + 1] = "z"
		candidates[#candidates + 1] = "libz.so.1"
		candidates[#candidates + 1] = "libz.dylib"
		for _, name in ipairs(candidates) do
			local ok, lib = pcall(ffi.load, name)
			if ok and lib then
				return lib
			end
		end
		return nil
	end
	zlib = loadZlib()
end

local Z_OK, Z_STREAM_END, Z_NO_FLUSH, Z_FINISH, Z_DEFLATED = 0, 1, 0, 4, 8
local ZLIB_VERSION = "1.2.11" -- only the major digit is actually checked by zlib

local function ffiDeflate(data)
	if not zlib then error("zlib is not available on this system", 0) end
	local strm = ffi.new("pob_mcp_z_stream")
	local ret = zlib.deflateInit2_(strm, 9, Z_DEFLATED, -15, 8, 0, ZLIB_VERSION, ffi.sizeof(strm))
	if ret ~= Z_OK then error("deflateInit2_ failed: code " .. ret, 0) end
	local inBuf = ffi.new("uint8_t[?]", #data, data)
	strm.next_in = inBuf
	strm.avail_in = #data
	local bufSize = 65536
	local outBuf = ffi.new("uint8_t[?]", bufSize)
	local chunks = { }
	repeat
		strm.next_out = outBuf
		strm.avail_out = bufSize
		ret = zlib.deflate(strm, Z_FINISH)
		if ret < Z_OK then
			zlib.deflateEnd(strm)
			error("deflate failed: code " .. ret, 0)
		end
		local have = bufSize - strm.avail_out
		if have > 0 then
			chunks[#chunks + 1] = ffi.string(outBuf, have)
		end
	until ret == Z_STREAM_END
	zlib.deflateEnd(strm)
	return table.concat(chunks)
end

local function ffiInflate(data)
	if not zlib then error("zlib is not available on this system", 0) end
	local strm = ffi.new("pob_mcp_z_stream")
	local ret = zlib.inflateInit2_(strm, -15, ZLIB_VERSION, ffi.sizeof(strm))
	if ret ~= Z_OK then error("inflateInit2_ failed: code " .. ret, 0) end
	local inBuf = ffi.new("uint8_t[?]", #data, data)
	strm.next_in = inBuf
	strm.avail_in = #data
	local bufSize = 65536
	local outBuf = ffi.new("uint8_t[?]", bufSize)
	local chunks = { }
	local have = 0
	local iterations = 0
	repeat
		strm.next_out = outBuf
		strm.avail_out = bufSize
		ret = zlib.inflate(strm, Z_NO_FLUSH)
		if ret ~= Z_OK and ret ~= Z_STREAM_END then
			zlib.inflateEnd(strm)
			error("inflate failed: code " .. ret, 0)
		end
		have = bufSize - strm.avail_out
		if have > 0 then
			chunks[#chunks + 1] = ffi.string(outBuf, have)
		end
		iterations = iterations + 1
		if iterations > 100000 then
			zlib.inflateEnd(strm)
			error("inflate: too many iterations, aborting (likely corrupt input)", 0)
		end
	until ret == Z_STREAM_END or (strm.avail_in == 0 and have == 0)
	zlib.inflateEnd(strm)
	return table.concat(chunks)
end

function Deflate(data)
	local ok, result = pcall(ffiDeflate, data)
	if ok then
		return result
	end
	stderrPrint("[pob-mcp] Deflate unavailable: " .. tostring(result))
	return ""
end
function Inflate(data)
	local ok, result = pcall(ffiInflate, data)
	if ok then
		return result
	end
	stderrPrint("[pob-mcp] Inflate unavailable: " .. tostring(result))
	return ""
end

-- ===========================================================================
-- Boot Path of Building
-- ===========================================================================

local bootOk, bootErr = pcall(function()
	dofile("Launch.lua")
	-- Deliberately NOT setting mainObject.continuousIntegrationMode: we want
	-- ModCache.lua to load normally for fast, accurate mod data, unlike the
	-- test harness which skips it to isolate mod-parsing changes.
	runCallback("OnInit")
	runCallback("OnFrame") -- need at least one frame for everything to initialise
	if mainObject.promptMsg then
		error("PoB reported a startup problem: " .. tostring(mainObject.promptMsg), 0)
	end
end)

if not bootOk then
	writeFrame({ id = json.null, error = { message = "bridge init failed: " .. tostring(bootErr) } })
	os.exit(1)
end

-- Tune LuaJIT GC to avoid 2x heap bloat over PoB's ~280 MB static data set.
collectgarbage("setpause", 115)
collectgarbage("setstepmul", 400)

-- The build module; once a build is loaded, all the good stuff is in here.
local build = mainObject.main.modes["BUILD"]

-- Cached base skill snapshots, base ModDBs & gem lookup table
local cachedSkillBuild = nil
local cachedSkillBaseRev = nil
local cachedSkillBases = nil
local cachedBaseBuild = nil
local cachedBaseRev = nil
local cachedBasePlayerDB = nil
local cachedBaseEnemyDB = nil
local cachedBaseMinionDB = nil
local cachedBaseDBChecked = false
local gemLookupByLower = nil

local function invalidateSkillBaseCache()
	cachedSkillBuild = nil
	cachedSkillBaseRev = nil
	cachedSkillBases = nil
	cachedBaseBuild = nil
	cachedBaseRev = nil
	cachedBasePlayerDB = nil
	cachedBaseEnemyDB = nil
	cachedBaseMinionDB = nil
	cachedBaseDBChecked = false
end

local function isBaseDBMutable(playerDB, enemyDB)
	-- CalcOffence/CalcPerform/CalcDefence call ReplaceMod on Config/recoup mods,
	-- which walks into modDB.parent. Only cache base DBs when none of those keys
	-- exist on the base layer, guaranteeing strict read-only reuse across item swaps.
	if playerDB and playerDB.mods then
		if playerDB.mods["Multiplier:MomentumStacks"]
			or playerDB.mods["EnergyShieldRecoup"]
			or playerDB.mods["PhysicalEnergyShieldRecoup"]
			or playerDB.mods["LightningEnergyShieldRecoup"]
			or playerDB.mods["ColdEnergyShieldRecoup"]
			or playerDB.mods["FireEnergyShieldRecoup"]
			or playerDB.mods["ChaosEnergyShieldRecoup"]
		then
			return true
		end
	end
	if enemyDB and enemyDB.mods and enemyDB.mods["Multiplier:ImpaleStacks"] then
		return true
	end
	return false
end

local function storeBaseDBCache(cp, ce, cm)
	local rev = build.outputRevision or 0
	cachedBaseBuild = build
	cachedBaseRev = rev
	cachedBaseDBChecked = true
	if cp and not isBaseDBMutable(cp, ce) then
		cachedBasePlayerDB = cp
		cachedBaseEnemyDB = ce
		cachedBaseMinionDB = cm
	else
		cachedBasePlayerDB = nil
		cachedBaseEnemyDB = nil
		cachedBaseMinionDB = nil
	end
end

local function getBaseDBSpecEnv()
	local rev = build.outputRevision or 0
	if cachedBaseBuild == build and cachedBaseRev == rev and cachedBaseDBChecked and cachedBasePlayerDB then
		return {
			cachedPlayerDB = cachedBasePlayerDB,
			cachedEnemyDB = cachedBaseEnemyDB,
			cachedMinionDB = cachedBaseMinionDB,
		}
	end
	return nil
end

local function atomicWriteFile(path, content)
	if type(content) ~= "string" or #content == 0 then
		error("refusing to write empty XML to " .. tostring(path), 0)
	end
	local tmpPath = path .. ".tmp." .. tostring(os.time()) .. "." .. tostring(math.random(100000, 999999))
	local f, err = io.open(tmpPath, "w")
	if not f then
		error("failed to open temp xml: " .. tostring(err), 0)
	end
	local okWrite, writeErr = f:write(content)
	local okClose, closeErr = f:close()
	if not okWrite or not okClose then
		os.remove(tmpPath)
		error("failed to write temp xml: " .. tostring(writeErr or closeErr), 0)
	end
	local okRen, renErr = os.rename(tmpPath, path)
	if not okRen then
		os.remove(tmpPath)
		error("failed to replace xml: " .. tostring(renErr), 0)
	end
	return path
end

-- ===========================================================================
-- Helpers
-- ===========================================================================

local function refreshBuild()
	invalidateSkillBaseCache()
	build.buildFlag = true
	runCallback("OnFrame")
end

local function ensureBuildLoaded()
	if not build or not build.calcsTab or not build.calcsTab.mainOutput then
		error("no build is loaded; call load_build_xml/load_build_code/new_build first", 0)
	end
end

local function scalarOrNull(v)
	local t = type(v)
	if t == "number" or t == "string" or t == "boolean" then
		return v
	end
	return json.null
end

local function isScalar(v)
	local t = type(v)
	return t == "number" or t == "string" or t == "boolean"
end

-- ===========================================================================
-- RPC methods
-- ===========================================================================

local methods = { }

methods.list_gems = function(params)
	params = params or { }
	local query = params.query and tostring(params.query):lower() or nil
	local onlySupports = params.onlySupports
	local limit = tonumber(params.limit) or 50
	local out = json.array({ })
	local total = 0
	for gemId, gemData in pairs(data.gems) do
		local isSupport = (gemData.grantedEffect and gemData.grantedEffect.support) and true or false
		local include = true
		if onlySupports ~= nil then
			include = (isSupport == onlySupports)
		end
		if include and query then
			local nameMatches = gemData.name and gemData.name:lower():find(query, 1, true)
			include = gemId:lower():find(query, 1, true) ~= nil or nameMatches ~= nil
		end
		if include then
			total = total + 1
			if #out < limit then
				out[#out + 1] = { gemId = gemId, name = gemData.name or gemId, isSupport = isSupport }
			end
		end
	end
	table.sort(out, function(a, b) return (a.name or "") < (b.name or "") end)
	return { gems = out, total = total, truncated = (total > #out) }
end

methods.ping = function()
	return { ok = true, buildLoaded = (build ~= nil and build.calcsTab ~= nil and build.calcsTab.mainOutput ~= nil) }
end

methods.new_build = function(params)
	invalidateSkillBaseCache()
	mainObject.main:SetMode("BUILD", false, (params and params.name) or "New Build")
	runCallback("OnFrame")
	build = mainObject.main.modes["BUILD"]
	return { ok = true }
end

methods.load_build_xml = function(params)
	if not params or not params.xml or params.xml == "" then
		error("params.xml is required", 0)
	end
	invalidateSkillBaseCache()
	mainObject.main:SetMode("BUILD", false, params.name or "", params.xml)
	runCallback("OnFrame")
	build = mainObject.main.modes["BUILD"]
	ensureBuildLoaded()
	collectgarbage("collect")
	return { ok = true }
end

methods.load_build_code = function(params)
	if not params or not params.code or params.code == "" then
		error("params.code is required", 0)
	end
	local code = params.code:gsub("%s+", ""):gsub("-", "+"):gsub("_", "/")
	local ok, decoded = pcall(common.base64.decode, code)
	if not ok or not decoded then
		error("failed to base64-decode build code: " .. tostring(decoded), 0)
	end
	local xmlText = Inflate(decoded)
	if not xmlText or xmlText == "" then
		error("failed to decode build code: zlib inflate produced no output (see stderr for the underlying zlib error, or pass raw XML via load_build_xml instead)", 0)
	end
	return methods.load_build_xml({ xml = xmlText, name = params.name })
end

methods.save_build_xml = function()
	ensureBuildLoaded()
	return { xml = build:SaveDB("code") }
end

methods.save_build_code = function()
	ensureBuildLoaded()
	local xmlText = build:SaveDB("code")
	local deflated = Deflate(xmlText)
	if not deflated or deflated == "" then
		error("zlib is not available: cannot produce a share code; use save_build_xml instead", 0)
	end
	local code = common.base64.encode(deflated):gsub("+", "-"):gsub("/", "_")
	return { code = code }
end

methods.get_stats = function(params)
	ensureBuildLoaded()
	local output = build.calcsTab.mainOutput
	local stats = { }
	if params and params.fields then
		for _, key in ipairs(params.fields) do
			stats[key] = scalarOrNull(output[key])
		end
	else
		for key, value in pairs(output) do
			if isScalar(value) then
				stats[key] = value
			end
		end
	end
	return { stats = stats }
end

methods.list_stat_keys = function()
	ensureBuildLoaded()
	local keys = json.array({ })
	for key, value in pairs(build.calcsTab.mainOutput) do
		if isScalar(value) then
			keys[#keys + 1] = key
		end
	end
	table.sort(keys)
	return { keys = keys }
end

methods.get_character = function()
	ensureBuildLoaded()
	local spec = build.spec
	local result = {
		level = build.characterLevel,
		classId = spec.curClassId,
		ascendClassId = spec.curAscendClassId,
		secondaryAscendClassId = spec.curSecondaryAscendClassId,
		mainSocketGroup = build.mainSocketGroup,
	}
	pcall(function()
		result.className = spec.tree.classes[spec.curClassId].name
	end)
	pcall(function()
		local classData = spec.tree.classes[spec.curClassId]
		if spec.curAscendClassId and spec.curAscendClassId ~= 0 then
			result.ascendClassName = classData.classes[spec.curAscendClassId].name
		end
	end)
	return result
end

methods.get_tree_state = function()
	ensureBuildLoaded()
	local allocIds = json.array({ })
	for id, node in pairs(build.spec.nodes) do
		if node.alloc then
			allocIds[#allocIds + 1] = id
		end
	end
	table.sort(allocIds)
	return {
		classId = build.spec.curClassId,
		ascendClassId = build.spec.curAscendClassId,
		-- #allocIds (not CountAllocNodes(), which excludes the automatic class-start
		-- node) so this always agrees with the length of allocatedNodes below.
		allocatedNodeCount = #allocIds,
		allocatedNodes = allocIds,
	}
end

methods.node_info = function(params)
	ensureBuildLoaded()
	local id = tonumber(params and params.id)
	if not id then error("params.id (node id) is required", 0) end
	local node = build.spec.nodes[id] or build.spec.tree.nodes[id]
	if not node then error("unknown node id " .. tostring(params.id), 0) end
	return {
		id = node.id,
		name = node.dn or node.name,
		type = node.type,
		stats = json.array(node.sd or { }),
		allocated = node.alloc == true,
		pathCost = node.path and #node.path or json.null,
		ascendancyName = node.ascendancyName or json.null,
	}
end

methods.search_tree = function(params)
	ensureBuildLoaded()
	params = params or { }
	local query = params.query and tostring(params.query):lower() or nil
	local wantType = params.type
	local ascendFilter = params.ascendancyName -- nil = no filter; false/"" = main tree only; a name = just that ascendancy
	local limit = tonumber(params.limit) or 200
	local results = json.array({ })
	for id, node in pairs(build.spec.nodes) do
		local include = true
		if wantType and node.type ~= wantType then
			include = false
		end
		if include and ascendFilter ~= nil then
			if ascendFilter == false or ascendFilter == "" then
				include = node.ascendancyName == nil
			else
				include = node.ascendancyName == ascendFilter
			end
		end
		if include and query then
			local haystack = (node.dn or node.name or ""):lower()
			if not haystack:find(query, 1, true) then
				local foundInStats = false
				if node.sd then
					for _, line in ipairs(node.sd) do
						if line:lower():find(query, 1, true) then
							foundInStats = true
							break
						end
					end
				end
				include = foundInStats
			end
		end
		if include then
			results[#results + 1] = {
				id = id,
				name = node.dn or node.name,
				type = node.type,
				stats = json.array(node.sd or { }),
				allocated = node.alloc == true,
				ascendancyName = node.ascendancyName or json.null,
				pathCost = node.path and #node.path or json.null,
			}
			if #results >= limit then
				break
			end
		end
	end
	table.sort(results, function(a, b) return a.id < b.id end)
	return { nodes = results, truncated = (#results >= limit) }
end

methods.alloc_node = function(params)
	ensureBuildLoaded()
	local id = tonumber(params and params.id)
	if not id then error("params.id (node id) is required", 0) end
	local node = build.spec.nodes[id]
	if not node then error("unknown node id " .. tostring(params.id), 0) end
	build.spec:AllocNode(node)
	refreshBuild()
	return { ok = true }
end

methods.dealloc_node = function(params)
	ensureBuildLoaded()
	local id = tonumber(params and params.id)
	if not id then error("params.id (node id) is required", 0) end
	local node = build.spec.nodes[id]
	if not node then error("unknown node id " .. tostring(params.id), 0) end
	build.spec:DeallocNode(node)
	refreshBuild()
	return { ok = true }
end

methods.node_path_cost = function(params)
	ensureBuildLoaded()
	local id = tonumber(params and params.id)
	if not id then error("params.id (node id) is required", 0) end
	local node = build.spec.nodes[id]
	if not node then error("unknown node id " .. tostring(params.id), 0) end
	return {
		cost = node.path and #node.path or json.null,
		alreadyAllocated = node.alloc == true,
	}
end

methods.list_classes = function()
	ensureBuildLoaded()
	local classes = json.array({ })
	for classId, classData in pairs(build.spec.tree.classes) do
		local ascendancies = json.array({ })
		if classData.classes then
			for ascendId, ascendData in pairs(classData.classes) do
				if ascendId ~= 0 then
					ascendancies[#ascendancies + 1] = { id = ascendId, name = ascendData.name }
				end
			end
			table.sort(ascendancies, function(a, b) return a.id < b.id end)
		end
		classes[#classes + 1] = { id = classId, name = classData.name, ascendancies = ascendancies }
	end
	table.sort(classes, function(a, b) return a.id < b.id end)
	return { classes = classes }
end

methods.select_class = function(params)
	ensureBuildLoaded()
	if not params then error("params.classId is required", 0) end
	-- PoB's own SelectClass/SelectAscendClass mutate spec state before fully
	-- validating an id (e.g. an invalid classId leaves curClassId set to the
	-- bad value and then errors deeper in), so this snapshots first and rolls
	-- back through the same tested load_build_xml path on any failure --
	-- callers should never see a partially-applied class change.
	local snapshot = build:SaveDB("select_class_snapshot")
	local ok, err = pcall(function()
		if params.classId ~= nil then
			build.spec:SelectClass(tonumber(params.classId))
		end
		if params.ascendClassId ~= nil then
			build.spec:SelectAscendClass(tonumber(params.ascendClassId))
		end
		if params.secondaryAscendClassId ~= nil then
			build.spec:SelectSecondaryAscendClass(tonumber(params.secondaryAscendClassId))
		end
	end)
	if not ok then
		methods.load_build_xml({ xml = snapshot, name = "select_class_rollback" })
		error("select_class failed and was rolled back: " .. tostring(err) .. " (use list_classes for valid ids)", 0)
	end
	refreshBuild()
	return { ok = true }
end

-- A build can hold several named passive tree specs (PoB's "Manage Trees" popup) and
-- switch between them; build.spec always points at whichever one is active. Every
-- existing tree tool (get_tree_state, alloc_node, search_tree, ...) already reads
-- through build.spec dynamically, so switching specs here makes them operate on the
-- newly-active one automatically -- no changes needed there.

methods.list_specs = function()
	ensureBuildLoaded()
	local specs = json.array({ })
	for index, spec in ipairs(build.treeTab.specList) do
		local ascendName = spec.curAscendClassName
		-- Count directly (not spec:CountAllocNodes(), which excludes the automatic
		-- class-start node) so this always agrees with get_tree_state's count for
		-- the same spec.
		local allocCount = 0
		for _, node in pairs(spec.nodes) do
			if node.alloc then
				allocCount = allocCount + 1
			end
		end
		specs[#specs + 1] = {
			index = index,
			title = spec.title or "Default",
			className = spec.curClassName,
			ascendClassName = (ascendName and ascendName ~= "None") and ascendName or json.null,
			allocatedNodeCount = allocCount,
			treeVersion = spec.treeVersion,
			active = (index == build.treeTab.activeSpec),
		}
	end
	return { specs = specs, activeSpec = build.treeTab.activeSpec }
end

methods.select_spec = function(params)
	ensureBuildLoaded()
	local index = tonumber(params and params.index)
	if not index then error("params.index is required", 0) end
	if not build.treeTab.specList[index] then error("unknown spec index " .. tostring(params.index), 0) end
	build.treeTab:SetActiveSpec(index)
	refreshBuild()
	return { ok = true }
end

methods.create_spec = function(params)
	ensureBuildLoaded()
	local newSpec = new("PassiveSpec"):PassiveSpec(build, build.spec.treeVersion)
	newSpec.title = (params and params.title) or "New Tree"
	newSpec:SelectClass(build.spec.curClassId)
	newSpec:SelectAscendClass(build.spec.curAscendClassId)
	newSpec:SelectSecondaryAscendClass(build.spec.curSecondaryAscendClassId)
	table.insert(build.treeTab.specList, newSpec)
	local newIndex = #build.treeTab.specList
	if not params or params.activate ~= false then
		build.treeTab:SetActiveSpec(newIndex)
	end
	refreshBuild()
	return { ok = true, index = newIndex }
end

methods.copy_spec = function(params)
	ensureBuildLoaded()
	local sourceIndex = tonumber(params and params.sourceIndex) or build.treeTab.activeSpec
	if not build.treeTab.specList[sourceIndex] then error("unknown spec index " .. tostring(sourceIndex), 0) end
	build.treeTab:CopyTree(sourceIndex, params and params.title)
	local newIndex = #build.treeTab.specList
	if not params or params.activate ~= false then
		build.treeTab:SetActiveSpec(newIndex)
	end
	refreshBuild()
	return { ok = true, index = newIndex }
end

methods.rename_spec = function(params)
	ensureBuildLoaded()
	local index = tonumber(params and params.index)
	if not index then error("params.index is required", 0) end
	local spec = build.treeTab.specList[index]
	if not spec then error("unknown spec index " .. tostring(params.index), 0) end
	if not params.title then error("params.title is required", 0) end
	spec.title = params.title
	return { ok = true }
end

methods.delete_spec = function(params)
	ensureBuildLoaded()
	local index = tonumber(params and params.index)
	if not index then error("params.index is required", 0) end
	if not build.treeTab.specList[index] then error("unknown spec index " .. tostring(params.index), 0) end
	if #build.treeTab.specList <= 1 then error("cannot delete the only remaining tree spec", 0) end
	table.remove(build.treeTab.specList, index)
	if index == build.treeTab.activeSpec or build.treeTab.activeSpec > #build.treeTab.specList then
		build.treeTab:SetActiveSpec(math.max(1, index - 1))
	end
	refreshBuild()
	return { ok = true }
end

methods.list_slots = function()
	ensureBuildLoaded()
	local slots = json.array({ })
	for _, slot in ipairs(build.itemsTab.orderedSlots) do
		local itemName = json.null
		if slot.selItemId and slot.selItemId ~= 0 and build.itemsTab.items[slot.selItemId] then
			itemName = build.itemsTab.items[slot.selItemId].name
		end
		slots[#slots + 1] = {
			slot = slot.slotName,
			itemId = slot.selItemId or 0,
			itemName = itemName,
		}
	end
	return { slots = slots }
end

-- A build can hold several named gear sets (PoB's item-set dropdown) and switch
-- between them; itemsTab.slots always reflects whichever one is active, so
-- list_slots/equip_item_raw/unequip_item already operate on the active set with
-- no changes needed once it's switched here.

methods.list_item_sets = function()
	ensureBuildLoaded()
	local sets = json.array({ })
	for _, id in ipairs(build.itemsTab.itemSetOrderList) do
		local set = build.itemsTab.itemSets[id]
		sets[#sets + 1] = {
			id = id,
			title = set.title or "Default",
			active = (id == build.itemsTab.activeItemSetId),
		}
	end
	return { itemSets = sets, activeItemSet = build.itemsTab.activeItemSetId }
end

methods.select_item_set = function(params)
	ensureBuildLoaded()
	local id = tonumber(params and params.id)
	if not id then error("params.id is required", 0) end
	if not build.itemsTab.itemSets[id] then error("unknown item set id " .. tostring(params.id), 0) end
	build.itemsTab:SetActiveItemSet(id)
	refreshBuild()
	return { ok = true }
end

methods.create_item_set = function(params)
	ensureBuildLoaded()
	local newSet = build.itemsTab:NewItemSet(nil, (params and params.title) or "New Set")
	if not params or params.activate ~= false then
		build.itemsTab:SetActiveItemSet(newSet.id)
	end
	refreshBuild()
	return { ok = true, id = newSet.id }
end

methods.copy_item_set = function(params)
	ensureBuildLoaded()
	local sourceId = tonumber(params and params.sourceId) or build.itemsTab.activeItemSetId
	if not build.itemsTab.itemSets[sourceId] then error("unknown item set id " .. tostring(sourceId), 0) end
	local newSet = build.itemsTab:CopyItemSet(sourceId, params and params.title)
	if not params or params.activate ~= false then
		build.itemsTab:SetActiveItemSet(newSet.id)
	end
	refreshBuild()
	return { ok = true, id = newSet.id }
end

methods.rename_item_set = function(params)
	ensureBuildLoaded()
	local id = tonumber(params and params.id)
	if not id then error("params.id is required", 0) end
	if not build.itemsTab.itemSets[id] then error("unknown item set id " .. tostring(params.id), 0) end
	if not params.title then error("params.title is required", 0) end
	build.itemsTab:RenameItemSet(id, params.title)
	return { ok = true }
end

methods.delete_item_set = function(params)
	ensureBuildLoaded()
	local id = tonumber(params and params.id)
	if not id then error("params.id is required", 0) end
	if not build.itemsTab.itemSets[id] then error("unknown item set id " .. tostring(params.id), 0) end
	if #build.itemsTab.itemSetOrderList <= 1 then error("cannot delete the only remaining item set", 0) end
	local orderIndex
	for i, sid in ipairs(build.itemsTab.itemSetOrderList) do
		if sid == id then
			orderIndex = i
			break
		end
	end
	build.itemsTab:DeleteItemSet(id, orderIndex)
	-- SetActiveItemSet falls back to itemSetOrderList[1] on its own if the id we just
	-- deleted was the active one, so this is safe to call unconditionally.
	build.itemsTab:SetActiveItemSet(build.itemsTab.activeItemSetId)
	refreshBuild()
	return { ok = true }
end

methods.equip_item_raw = function(params)
	ensureBuildLoaded()
	if not params or not params.text then error("params.text (raw item text) is required", 0) end
	local item = new("Item"):Item(params.text)
	if not item.base then
		error("could not parse item text (unrecognised base type or format)", 0)
	end
	build.itemsTab:AddItem(item, true)
	local slotName = params.slot
	if not slotName then
		for _, slot in ipairs(build.itemsTab.orderedSlots) do
			local shown = (not slot.IsShown) or slot:IsShown()
			if shown and build.itemsTab:IsItemValidForSlot(item, slot.slotName) then
				slotName = slot.slotName
				break
			end
		end
	end
	if not slotName or not build.itemsTab.slots[slotName] then
		error("no compatible slot found for this item; pass params.slot explicitly", 0)
	end
	build.itemsTab.slots[slotName]:SetSelItemId(item.id)
	build.itemsTab:PopulateSlots()
	invalidateSkillBaseCache()
	refreshBuild()
	return { ok = true, itemId = item.id, slot = slotName, itemName = item.name }
end

methods.unequip_item = function(params)
	ensureBuildLoaded()
	if not params or not params.slot then error("params.slot is required", 0) end
	local slot = build.itemsTab.slots[params.slot]
	if not slot then error("unknown slot " .. tostring(params.slot), 0) end
	slot:SetSelItemId(0)
	invalidateSkillBaseCache()
	refreshBuild()
	return { ok = true }
end

methods.select_slot_item = function(params)
	ensureBuildLoaded()
	if not params or not params.slot then error("params.slot is required", 0) end
	local slot = build.itemsTab.slots[params.slot]
	if not slot then error("unknown slot " .. tostring(params.slot), 0) end
	slot:SetSelItemId(tonumber(params.itemId) or 0)
	invalidateSkillBaseCache()
	refreshBuild()
	return { ok = true }
end

local function getSkillGroupLabel(group)
	if group.label and group.label ~= "" then
		return group.label
	end
	if group.displaySkillList and group.displaySkillList[1] and group.displaySkillList[1].activeEffect then
		local ge = group.displaySkillList[1].activeEffect.grantedEffect
		if ge and ge.name then return ge.name end
	end
	if group.gemList and group.gemList[1] then
		local g = group.gemList[1]
		return (g.nameSpec and g.nameSpec ~= "" and g.nameSpec) or g.skillId or "Skill"
	end
	return "Skill"
end

local function pickPrimaryDps(out)
	if not out then return 0 end
	for _, k in ipairs({ "CombinedDPS", "TotalDPS", "WithIgniteDPS", "TotalDotDPS", "AverageDamage" }) do
		local v = out[k]
		if type(v) == "number" and v == v and v > 0 then
			return v
		end
	end
	return 0
end

local function extractSkillMetrics(out)
	if not out then
		return {
			dps = 0, avg = 0, ign = 0, bld = 0, psn = 0, dot = 0,
			spd = 0, hit = 0, crit = 0, critMul = 0, manaCost = 0, aoe = 1,
		}
	end
	local dps = pickPrimaryDps(out)
	local ign = tonumber(out.IgniteDPS) or 0
	return {
		dps = dps,
		avg = tonumber(out.AverageDamage) or 0,
		ign = ign,
		bld = tonumber(out.BleedDPS) or 0,
		psn = tonumber(out.PoisonDPS) or 0,
		dot = tonumber(out.TotalDotDPS) or 0,
		spd = tonumber(out.Speed) or 0,
		hit = tonumber(out.HitChance) or 0,
		crit = tonumber(out.CritChance) or 0,
		critMul = tonumber(out.CritMultiplier) or 0,
		manaCost = tonumber(out.ManaCost) or 0,
		aoe = tonumber(out.AreaOfEffectMod) or 1,
	}
end

local function findActiveSkillForGroup(env, group)
	if not env or not env.player or not env.player.activeSkillList or not group then
		return nil
	end
	local targetIdx = group.mainActiveSkill or 1
	local matchCount = 0
	local firstMatch = nil
	for _, activeSkill in ipairs(env.player.activeSkillList) do
		if activeSkill.socketGroup == group then
			matchCount = matchCount + 1
			if matchCount == 1 then
				firstMatch = activeSkill
			end
			if matchCount == targetIdx then
				return activeSkill
			end
		end
	end
	return firstMatch
end

local SKILL_ACCEL = {
	nodeAlloc = true,
	requirementsItems = true,
	requirementsGems = true,
	skills = true,
	everything = true,
}

local function runSecondarySkillCalc(calcs, calcFunc, sharedEnv, cachedPlayerDB, cachedEnemyDB, cachedMinionDB, baseOverride, skIdx, group)
	local skOverride = {
		repSlotName = baseOverride.repSlotName,
		repItem = baseOverride.repItem,
		toggleFlask = baseOverride.toggleFlask,
		toggleCharm = baseOverride.toggleCharm,
		mainSocketGroup = skIdx,
	}
	if sharedEnv and group and calcs then
		local groupSet = build.skillsTab.GetSocketGroupWeaponSet and build.skillsTab:GetSocketGroupWeaponSet(group) or sharedEnv.weaponSet
		if groupSet == sharedEnv.weaponSet then
			local activeSkill = findActiveSkillForGroup(sharedEnv, group)
			if activeSkill then
				local ok, out = pcall(function()
					local nextEnv = calcs.initEnv(build, "CALCULATOR", skOverride, {
						cachedPlayerDB = cachedPlayerDB,
						cachedEnemyDB = cachedEnemyDB,
						cachedMinionDB = cachedMinionDB,
						env = sharedEnv,
						accelerate = SKILL_ACCEL,
					})
					nextEnv.player.mainSkill = activeSkill
					nextEnv.triggerSourceCache = { }
					calcs.perform(nextEnv, true)
					return nextEnv.player.output
				end)
				if ok and out then
					return out
				end
			end
		end
	end
	local ok, out = pcall(calcFunc, skOverride, false, nil, true)
	if ok and out then
		return out
	end
	return nil
end

local function getBaseSkillSnapshots(calcFunc, outputBase)
	local rev = build.outputRevision or 0
	if cachedSkillBuild == build and cachedSkillBaseRev == rev and cachedSkillBases then
		return cachedSkillBases
	end
	local list = { }
	local mainIdx = build.mainSocketGroup or 1
	local groups = (build.skillsTab and build.skillsTab.socketGroupList) or { }
	local calcs = build.calcsTab and build.calcsTab.calcs
	local baseEnv, cachedPlayerDB, cachedEnemyDB, cachedMinionDB
	local emptyOverride = { }
	for idx, group in ipairs(groups) do
		if group.enabled ~= false and group.gemList and #group.gemList > 0 then
			local label = getSkillGroupLabel(group)
			if label ~= "Thorns" or idx == mainIdx then
				local out
				if idx == mainIdx and outputBase then
					out = outputBase
				else
					if not baseEnv and calcs then
						local specEnv = getBaseDBSpecEnv()
						local okInit, e, cp, ce, cm = pcall(calcs.initEnv, build, "CALCULATOR", emptyOverride, specEnv)
						if okInit and e then
							baseEnv, cachedPlayerDB, cachedEnemyDB, cachedMinionDB = e, cp, ce, cm
							if not specEnv then
								storeBaseDBCache(cp, ce, cm)
							end
						end
					end
					out = runSecondarySkillCalc(calcs, calcFunc, baseEnv, cachedPlayerDB, cachedEnemyDB, cachedMinionDB, emptyOverride, idx, group)
				end
				if out then
					local m = extractSkillMetrics(out)
					if m.dps > 0 or m.avg > 0 or idx == mainIdx then
						list[#list + 1] = {
							index = idx,
							name = label,
							isMain = (idx == mainIdx),
							includeInFullDPS = (group.includeInFullDPS == true),
							baseDps = m.dps,
							baseAvgHit = m.avg,
							baseIgniteDps = m.ign,
							baseBleedDps = m.bld,
							basePoisonDps = m.psn,
							baseDotDps = m.dot,
							baseSpeed = m.spd,
							baseHitChance = m.hit,
							baseCritChance = m.crit,
							baseCritMulti = m.critMul,
							baseManaCost = m.manaCost,
							baseAoeMod = m.aoe,
						}
					end
				end
			end
		end
	end
	table.sort(list, function(a, b)
		if a.isMain ~= b.isMain then return a.isMain end
		if a.includeInFullDPS ~= b.includeInFullDPS then return a.includeInFullDPS end
		if a.baseDps ~= b.baseDps then return a.baseDps > b.baseDps end
		return a.index < b.index
	end)
	while #list > 10 do
		list[#list] = nil
	end
	cachedSkillBuild = build
	cachedSkillBaseRev = rev
	cachedSkillBases = list
	return list
end

local function extractItemSummary(item)
	local runeCount = 0
	local hasRunesTable = false
	if type(item.runes) == "table" and #item.runes > 0 then
		hasRunesTable = true
		for _, r in ipairs(item.runes) do
			if r and r ~= "" and r ~= "None" then
				runeCount = runeCount + 1
			end
		end
	end
	if not hasRunesTable or (runeCount == 0 and item.runeModLines and #item.runeModLines > 0) then
		runeCount = (item.runeModLines and #item.runeModLines) or 0
	end
	local props = {
		quality = tonumber(item.quality) or 0,
		itemLevel = tonumber(item.itemLevel) or 0,
		corrupted = item.corrupted == true,
		runeCount = runeCount,
		armour = 0,
		evasion = 0,
		energyShield = 0,
		blockChance = 0,
		pDps = 0,
		eDps = 0,
		cDps = 0,
		totalDps = 0,
		sockets = math.max(item.sockets and #item.sockets or 0, tonumber(item.itemSocketCount) or 0),
		mods = json.array({ }),
	}
	if item.armourData then
		props.armour = tonumber(item.armourData.Armour) or 0
		props.evasion = tonumber(item.armourData.Evasion) or 0
		props.energyShield = tonumber(item.armourData.EnergyShield) or 0
		props.blockChance = tonumber(item.armourData.BlockChance) or 0
	end
	if item.weaponData and item.weaponData[1] then
		local wd = item.weaponData[1]
		props.pDps = tonumber(wd.PhysicalDPS) or 0
		props.eDps = tonumber(wd.ElementalDPS) or 0
		props.cDps = tonumber(wd.ChaosDPS) or 0
		props.totalDps = tonumber(wd.TotalDPS) or 0
	end
	local kindMap = {
		{ "implicitModLines", "implicit" },
		{ "enchantModLines", "enchant" },
		{ "runeModLines", "rune" },
		{ "explicitModLines", "explicit" },
	}
	for _, pair in ipairs(kindMap) do
		local list = item[pair[1]]
		if type(list) == "table" then
			for _, m in ipairs(list) do
				if m and m.line and m.line ~= "" then
					local kind = pair[2]
					if m.fractured then kind = "fractured" end
					if m.crafted then kind = "crafted" end
					props.mods[#props.mods + 1] = {
						line = m.line,
						kind = kind,
					}
				end
			end
		end
	end
	return props
end

local function cleanStatValue(v)
	if type(v) == "number" then
		if v ~= v then
			return 0
		elseif v == math.huge or v > 1e14 then
			return 1e15
		elseif v == -math.huge or v < -1e14 then
			return -1e15
		end
		return v
	end
	return scalarOrNull(v)
end

local function checkUnequipsOffhand(item, sname)
	if not sname or not sname:match("^Weapon 1") or not item or not item.base or not item.base.type then
		return nil
	end
	local wti = data and data.weaponTypeInfo and data.weaponTypeInfo[item.base.type]
	if not wti or wti.oneHand then
		return nil
	end
	local offSlotName = sname:gsub("^Weapon 1", "Weapon 2")
	local offSlot = build.itemsTab.slots[offSlotName]
	if not offSlot or not offSlot.selItemId or offSlot.selItemId == 0 then
		return nil
	end
	local offItem = build.itemsTab.items[offSlot.selItemId]
	if not offItem or not offItem.base then
		return nil
	end
	local modDB = build.calcsTab and build.calcsTab.mainEnv and build.calcsTab.mainEnv.modDB
	local giantsBlood = modDB and modDB:Flag(nil, "GiantsBlood") or false
	local instrumentsOfPower = modDB and modDB:Flag(nil, "InstrumentsOfPower") or false
	local lordOfTheWilds = modDB and modDB:Flag(nil, "LordOfTheWilds") or false
	local arcaneArchery = modDB and modDB:Flag(nil, "ArcaneArchery") or false
	local allowOffHand =
		(item.base.type == "Bow" and offItem.type == "Quiver")
		or (arcaneArchery and item.base.type == "Bow" and offItem.base.type == "Wand")
		or (lordOfTheWilds and item.base.type == "Talisman" and offItem.base.type == "Sceptre" and offItem.rarity ~= "UNIQUE" and offItem.rarity ~= "RELIC")
		or (instrumentsOfPower and item.base.type == "Staff" and offItem.base.type == "Focus")
		or (giantsBlood and offItem.type ~= "Quiver" and (item.base.type == "Two Hand Sword" or item.base.type == "Two Hand Axe" or item.base.type == "Two Hand Mace"))
	if not allowOffHand then
		return offItem.name or offItem.baseName or "Offhand"
	end
	return nil
end

local function extractStatsForFields(out, fields)
	local res = { }
	if not out then return res end
	if fields and #fields > 0 then
		for _, k in ipairs(fields) do
			res[k] = cleanStatValue(out[k])
		end
	else
		for k, v in pairs(out) do
			if type(k) == "string" and isScalar(v) then
				res[k] = cleanStatValue(v)
			end
		end
	end
	return res
end

local function isWeapon2BlockedByTwoHand(sname)
	if not sname or not sname:match("^Weapon 2") then
		return false
	end
	local mainSlotName = sname:gsub("^Weapon 2", "Weapon 1")
	local mainSlot = build.itemsTab.slots[mainSlotName]
	local mainItem = mainSlot and mainSlot.selItemId and mainSlot.selItemId ~= 0 and build.itemsTab.items[mainSlot.selItemId]
	local mainWti = mainItem and mainItem.base and mainItem.base.type and data and data.weaponTypeInfo and data.weaponTypeInfo[mainItem.base.type]
	return (mainWti and not mainWti.oneHand) and true or false
end

local function compareSingleItem(itemText, explicitSlot, fields, calcFunc, calcs, usedFullDPS, baseSkills, groups)
	local item = new("Item"):Item(itemText)
	if not item.base then
		error("could not parse item text (unrecognised base type or format)", 0)
	end

	-- Collect all compatible active/shown slots (supports Weapon Set 2, Ring 3,
	-- all allocated Jewel sockets, and all shown Flask/Charm slots).
	local candidateSlots = { }
	local seen = { }
	if explicitSlot and explicitSlot ~= "" then
		if explicitSlot:match("^Weapon 2") and not build.itemsTab:IsItemValidForSlot(item, explicitSlot) then
			if isWeapon2BlockedByTwoHand(explicitSlot) then
				error("Requires 1H weapon (currently using 2H weapon)", 0)
			end
		end
		candidateSlots[#candidateSlots + 1] = explicitSlot
	else
		for _, slot in ipairs(build.itemsTab.orderedSlots) do
			local sname = slot.slotName
			local shown = (not slot.IsShown) or slot:IsShown()
			if shown and not seen[sname] and build.itemsTab:IsItemValidForSlot(item, sname) then
				seen[sname] = true
				candidateSlots[#candidateSlots + 1] = sname
			end
		end
		-- Never run a bogus dual-wield Weapon 2 calc when Weapon 1 holds a 2H weapon
		-- without an enabling keystone (Giant's Blood, Instruments of Power, etc.).
		if #candidateSlots == 0 then
			local isOffhandCandidate = item.type == "Shield"
				or item.type == "Quiver"
				or item.type == "Focus"
				or (item.base.tags and item.base.tags.onehand)
			if isOffhandCandidate then
				for _, slot in ipairs(build.itemsTab.orderedSlots) do
					local sname = slot.slotName
					local shown = (not slot.IsShown) or slot:IsShown()
					if shown and isWeapon2BlockedByTwoHand(sname) then
						error("Requires 1H weapon (currently using 2H weapon)", 0)
					end
				end
			end
		end
	end
	if #candidateSlots == 0 then
		error("no compatible slot found for this item", 0)
	end

	local comparisons = json.array({ })

	for _, sname in ipairs(candidateSlots) do
		local slotObj = build.itemsTab.slots[sname]
		local eqName = json.null
		local eqId = 0
		if slotObj and slotObj.selItemId and slotObj.selItemId ~= 0 and build.itemsTab.items[slotObj.selItemId] then
			eqId = slotObj.selItemId
			eqName = build.itemsTab.items[eqId].name
		end

		local slotOverride = { repSlotName = sname, repItem = item }
		if item.type == "Flask" and slotObj and not slotObj.active then
			slotOverride.toggleFlask = item
		elseif item.type == "Charm" and slotObj and not slotObj.active then
			slotOverride.toggleCharm = item
		end

		-- Single calcs.initEnv + perform per candidate slot; reuse cached base ModDBs
		-- across slots/items and reuse slotEnv for secondary skills.
		local slotEnv, cachedPlayerDB, cachedEnemyDB, cachedMinionDB
		local newOut
		if calcs then
			local specEnv = getBaseDBSpecEnv()
			local okInit, e, cp, ce, cm = pcall(calcs.initEnv, build, "CALCULATOR", slotOverride, specEnv)
			if okInit and e then
				slotEnv, cachedPlayerDB, cachedEnemyDB, cachedMinionDB = e, cp, ce, cm
				if not specEnv then
					storeBaseDBCache(cp, ce, cm)
				end
				slotEnv.triggerSourceCache = { }
				local okPerf = pcall(calcs.perform, slotEnv)
				if okPerf and slotEnv.player and slotEnv.player.output then
					newOut = slotEnv.player.output
					if usedFullDPS then
						local okFull, fullDPS = pcall(calcs.calcFullDPS, build, "CALCULATOR", slotOverride, {
							cachedPlayerDB = cachedPlayerDB,
							cachedEnemyDB = cachedEnemyDB,
							cachedMinionDB = cachedMinionDB,
							env = nil,
							triggerSourceCache = slotEnv.triggerSourceCache,
						})
						if okFull and fullDPS then
							newOut.SkillDPS = fullDPS.skills
							newOut.FullDPS = fullDPS.combinedDPS
							newOut.FullDotDPS = fullDPS.TotalDotDPS
						else
							newOut = nil
							slotEnv = nil
						end
					end
				else
					slotEnv = nil
				end
			end
		end
		if not newOut then
			newOut = calcFunc(slotOverride, true)
		end

		-- Extract newStats and main-skill metrics BEFORE secondary skill passes reuse slotEnv.
		local newStats = extractStatsForFields(newOut, fields)
		local mainMetrics = extractSkillMetrics(newOut)

		local skillChanges = json.array({ })
		for _, sk in ipairs(baseSkills) do
			local m
			if sk.isMain then
				m = mainMetrics
			else
				local skOut = runSecondarySkillCalc(
					calcs, calcFunc, slotEnv, cachedPlayerDB, cachedEnemyDB, cachedMinionDB,
					slotOverride, sk.index, groups[sk.index]
				)
				m = extractSkillMetrics(skOut)
			end
			skillChanges[#skillChanges + 1] = {
				index = sk.index,
				name = sk.name,
				isMain = sk.isMain,
				includeInFullDPS = sk.includeInFullDPS,
				baseDps = sk.baseDps,
				newDps = m.dps,
				baseAvgHit = sk.baseAvgHit,
				newAvgHit = m.avg,
				baseIgniteDps = sk.baseIgniteDps,
				newIgniteDps = m.ign,
				baseBleedDps = sk.baseBleedDps,
				newBleedDps = m.bld,
				basePoisonDps = sk.basePoisonDps,
				newPoisonDps = m.psn,
				baseDotDps = sk.baseDotDps,
				newDotDps = m.dot,
				baseSpeed = sk.baseSpeed,
				newSpeed = m.spd,
				baseHitChance = sk.baseHitChance,
				newHitChance = m.hit,
				baseCritChance = sk.baseCritChance,
				newCritChance = m.crit,
				baseCritMulti = sk.baseCritMulti,
				newCritMulti = m.critMul,
				baseManaCost = sk.baseManaCost,
				newManaCost = m.manaCost,
				baseAoeMod = sk.baseAoeMod,
				newAoeMod = m.aoe,
			}
		end

		local unequipOff = checkUnequipsOffhand(item, sname)
		comparisons[#comparisons + 1] = {
			slot = sname,
			equippedItemId = eqId,
			equippedItemName = eqName,
			newStats = newStats,
			skills = skillChanges,
			unequipsOffhand = unequipOff or "",
		}
	end

	return {
		ok = true,
		itemName = item.name or "",
		baseName = item.baseName or "",
		itemType = item.type or "",
		rarity = item.rarity or "",
		reqLevel = item.requirements and item.requirements.level or 0,
		reqStr = item.requirements and item.requirements.str or 0,
		reqDex = item.requirements and item.requirements.dex or 0,
		reqInt = item.requirements and item.requirements.int or 0,
		itemProps = extractItemSummary(item),
		comparisons = comparisons,
	}
end

methods.compare_item_raw = function(params)
	ensureBuildLoaded()
	if not params or not params.text then error("params.text (raw item text) is required", 0) end
	local fields = params.fields
	local calcFunc, outputBase = build.calcsTab:GetMiscCalculator()
	local calcs = build.calcsTab and build.calcsTab.calcs
	local usedFullDPS = (outputBase and outputBase.FullDPS ~= nil)
	local baseStats = extractStatsForFields(outputBase, fields)
	local baseSkills = getBaseSkillSnapshots(calcFunc, outputBase)
	local groups = (build.skillsTab and build.skillsTab.socketGroupList) or { }
	local res = compareSingleItem(params.text, params.slot, fields, calcFunc, calcs, usedFullDPS, baseSkills, groups)
	res.baseStats = baseStats
	return res
end

methods.compare_batch_raw = function(params)
	ensureBuildLoaded()
	if not params or type(params.items) ~= "table" then
		error("params.items (array of raw item strings) is required", 0)
	end
	local fields = params.fields
	local calcFunc, outputBase = build.calcsTab:GetMiscCalculator()
	local calcs = build.calcsTab and build.calcsTab.calcs
	local usedFullDPS = (outputBase and outputBase.FullDPS ~= nil)
	local baseStats = extractStatsForFields(outputBase, fields)
	local baseSkills = getBaseSkillSnapshots(calcFunc, outputBase)
	local groups = (build.skillsTab and build.skillsTab.socketGroupList) or { }
	local results = json.array({ })
	for i = 1, #params.items do
		local itemText = params.items[i]
		if type(itemText) ~= "string" or itemText == "" then
			results[i] = { ok = false, error = "empty or non-string item text" }
		else
			local ok, resOrErr = pcall(
				compareSingleItem,
				itemText, nil, fields, calcFunc, calcs, usedFullDPS, baseSkills, groups
			)
			if ok then
				results[i] = resOrErr
			else
				results[i] = { ok = false, error = tostring(resOrErr) }
			end
		end
	end
	return {
		ok = true,
		baseStats = baseStats,
		results = results,
	}
end

methods.equip_and_save = function(params)
	ensureBuildLoaded()
	if not params or not params.text then error("params.text is required", 0) end
	local item = new("Item"):Item(params.text)
	if not item.base then
		error("could not parse item text", 0)
	end
	local slotName = params.slot
	if slotName and slotName ~= "" then
		if not build.itemsTab.slots[slotName] then
			error("unknown slot: " .. tostring(slotName), 0)
		end
		if not build.itemsTab:IsItemValidForSlot(item, slotName) then
			error("item is not compatible with slot: " .. tostring(slotName), 0)
		end
	else
		for _, slot in ipairs(build.itemsTab.orderedSlots) do
			local sname = slot.slotName
			local shown = (not slot.IsShown) or slot:IsShown()
			if shown and build.itemsTab:IsItemValidForSlot(item, sname) then
				slotName = sname
				break
			end
		end
	end
	if not slotName or not build.itemsTab.slots[slotName] then
		error("invalid or incompatible slot: " .. tostring(slotName), 0)
	end
	build.itemsTab:AddItem(item, true)
	build.itemsTab.slots[slotName]:SetSelItemId(item.id)
	build.itemsTab:PopulateSlots()
	invalidateSkillBaseCache()
	refreshBuild()

	local xmlText = build:SaveDB("code")
	local savedPath = nil
	if params.path and params.path ~= "" then
		savedPath = atomicWriteFile(params.path, xmlText)
	end
	return {
		ok = true,
		slot = slotName,
		itemName = item.name or "",
		savedPath = savedPath,
	}
end

methods.import_character_json = function(params)
	ensureBuildLoaded()
	if not params or not params.charJson then error("params.charJson is required", 0) end
	local dkjson = require("dkjson")
	local decoded, _, errParse = dkjson.decode(params.charJson)
	if errParse or type(decoded) ~= "table" then
		error("failed to decode character JSON: " .. tostring(errParse), 0)
	end
	local charData = decoded.character or decoded
	if type(charData) ~= "table" then
		error("missing character payload in JSON", 0)
	end

	local importTab = build.importTab
	if not importTab then
		error("build.importTab unavailable", 0)
	end

	-- Snapshot current build XML for rollback on partial import failure
	local prevXml = build:SaveDB("import_rollback")
	local prevName = build.buildName or "import_rollback"

	local okImport, importErr = pcall(function()
		-- Ensure clear flags are enabled for clean re-import
		if importTab.controls then
			if importTab.controls.charImportTreeClearJewels then
				importTab.controls.charImportTreeClearJewels.state = (params.clearJewels ~= false)
			end
			if importTab.controls.charImportItemsClearItems then
				importTab.controls.charImportItemsClearItems.state = (params.clearItems ~= false)
			end
			if importTab.controls.charImportItemsClearSkills then
				importTab.controls.charImportItemsClearSkills.state = (params.clearSkills ~= false)
			end
		end
		if charData.name and common and common.sha1 then
			importTab.lastCharacterHash = common.sha1(charData.name)
		end
		if charData.league then
			importTab.lastLeague = charData.league
		end
		importTab.lastRealm = "PoE2"

		if charData.passives then
			importTab:ImportPassiveTreeAndJewels(charData)
		end
		if charData.equipment or charData.skills then
			importTab:ImportItemsAndSkills(charData)
		end
	end)

	if not okImport then
		if prevXml and #prevXml > 0 then
			pcall(methods.load_build_xml, { xml = prevXml, name = prevName })
		end
		error("character import failed and was rolled back: " .. tostring(importErr), 0)
	end

	invalidateSkillBaseCache()
	refreshBuild()
	collectgarbage("collect")

	local xmlText = build:SaveDB("code")
	local savedPath = nil
	if params.path and params.path ~= "" then
		savedPath = atomicWriteFile(params.path, xmlText)
	end

	local allocCount = 0
	if build.spec and build.spec.allocNodes then
		for _ in pairs(build.spec.allocNodes) do allocCount = allocCount + 1 end
	end
	local itemCount = 0
	if build.itemsTab and build.itemsTab.slots then
		for _, s in pairs(build.itemsTab.slots) do
			if s.selItemId and s.selItemId ~= 0 and ((not s.IsShown) or s:IsShown()) then
				itemCount = itemCount + 1
			end
		end
	end
	return {
		ok = true,
		name = charData.name or "",
		level = build.characterLevel or charData.level or 0,
		className = build.spec and build.spec.curClassName or "",
		ascendClassName = build.spec and build.spec.curAscendClassName or "",
		allocatedCount = allocCount,
		itemCount = itemCount,
		skillGroupCount = build.skillsTab and #build.skillsTab.socketGroupList or 0,
		savedPath = savedPath,
	}
end

methods.get_build_snapshot = function(params)
	ensureBuildLoaded()
	local ch = methods.get_character()
	if build.importTab then
		ch.lastCharacterHash = build.importTab.lastCharacterHash or ""
		ch.lastLeague = build.importTab.lastLeague or ""
		ch.lastRealm = build.importTab.lastRealm or "PoE2"
	end
	local allocIds = json.array({ })
	if build.spec and build.spec.allocNodes then
		for nid, _ in pairs(build.spec.allocNodes) do
			if type(nid) == "number" then
				allocIds[#allocIds + 1] = nid
			end
		end
	end
	table.sort(allocIds)

	local skills = json.array({ })
	local groups = (build.skillsTab and build.skillsTab.socketGroupList) or { }
	for gi, grp in ipairs(groups) do
		local gList = json.array({ })
		for _, gem in ipairs(grp.gemList or { }) do
			local ge = gem.grantedEffect or (gem.gemData and gem.gemData.grantedEffect)
			local isSup = (ge and ge.support) and true or false
			local name = (gem.gemData and gem.gemData.name) or (ge and ge.name) or gem.nameSpec or gem.skillId or ""
			gList[#gList + 1] = {
				name = name,
				gemId = gem.gemId or "",
				skillId = gem.skillId or "",
				isSupport = isSup,
				level = gem.level or 1,
				quality = gem.quality or 0,
				enabled = gem.enabled ~= false,
			}
		end
		skills[#skills + 1] = {
			index = gi,
			label = getSkillGroupLabel(grp),
			enabled = grp.enabled ~= false,
			gems = gList,
		}
	end

	local items = { }
	if build.itemsTab and build.itemsTab.orderedSlots then
		for _, slot in ipairs(build.itemsTab.orderedSlots) do
			local sname = slot.slotName
			local shown = (not slot.IsShown) or slot:IsShown()
			if shown and not sname:match("Swap") and not sname:match("Socket") then
				if slot.selItemId and slot.selItemId ~= 0 and build.itemsTab.items[slot.selItemId] then
					local it = build.itemsTab.items[slot.selItemId]
					items[sname] = {
						name = it.name or "",
						base = it.baseName or "",
						rarity = it.rarity or "",
						type = it.type or "",
					}
				end
			end
		end
	end

	local baseStats = extractStatsForFields(
		build.calcsTab and build.calcsTab.mainOutput,
		params and params.fields
	)

	return {
		ok = true,
		character = ch,
		allocatedNodeIds = allocIds,
		skills = skills,
		items = items,
		baseStats = baseStats,
	}
end

methods.resolve_guide_metadata = function(params)
	ensureBuildLoaded()
	params = params or { }
	local nodesOut = { }
	local tree = build.spec and build.spec.tree
	if params.nodeIds and tree and tree.nodes then
		for _, nid in ipairs(params.nodeIds) do
			local idNum = tonumber(nid)
			local n = idNum and tree.nodes[idNum]
			if n then
				local ntype = "Small"
				if n.type == "Keystone" then ntype = "Keystone"
				elseif n.type == "Notable" then ntype = "Notable"
				elseif n.type == "Socket" then ntype = "Socket"
				elseif n.ascendancyName and n.ascendancyName ~= "" then ntype = "Ascendancy"
				end
				local stats = json.array({ })
				if type(n.sd) == "table" then
					for _, s in ipairs(n.sd) do
						if type(s) == "string" then stats[#stats + 1] = s end
					end
				end
				nodesOut[tostring(idNum)] = {
					id = idNum,
					name = n.dn or ("Node " .. tostring(idNum)),
					nodeType = ntype,
					ascendancy = n.ascendancyName or "",
					stats = stats,
				}
			end
		end
	end

	local gemsOut = { }
	if params.gemIds and data and data.gems then
		-- Build lowercase lookup once and cache as module upvalue
		if not gemLookupByLower then
			gemLookupByLower = { }
			for gid, gdata in pairs(data.gems) do
				gemLookupByLower[gid:lower()] = gdata
				if gdata.name then gemLookupByLower[gdata.name:lower()] = gdata end
				-- Also strip Metadata/Items/Gem(s)/ prefix variants
				local short = gid:match("([^/]+)$")
				if short then gemLookupByLower[short:lower()] = gdata end
			end
		end
		for _, rawId in ipairs(params.gemIds) do
			local s = tostring(rawId)
			local gd = data.gems[s] or gemLookupByLower[s:lower()]
			if not gd then
				local short = s:match("([^/]+)$")
				if short then gd = gemLookupByLower[short:lower()] end
			end
			if gd then
				local isSup = (gd.grantedEffect and gd.grantedEffect.support) and true or false
				gemsOut[s] = {
					name = gd.name or s,
					isSupport = isSup,
					gemId = gd.id or s,
				}
			end
		end
	end

	return { ok = true, nodes = nodesOut, gems = gemsOut }
end

methods.decode_pob_code = function(params)
	if not params or not params.code then error("params.code is required", 0) end
	local code = params.code:gsub("%s+", ""):gsub("-", "+"):gsub("_", "/")
	local ok, decoded = pcall(common.base64.decode, code)
	if not ok or not decoded then
		error("base64 decode failed", 0)
	end
	local xmlText = Inflate(decoded)
	if not xmlText or xmlText == "" then
		error("zlib inflate failed", 0)
	end
	return { ok = true, xml = xmlText }
end

methods.get_skills = function()
	ensureBuildLoaded()
	local groups = json.array({ })
	for i, group in ipairs(build.skillsTab.socketGroupList) do
		local gems = json.array({ })
		for gi, gem in ipairs(group.gemList) do
			gems[#gems + 1] = {
				index = gi,
				nameSpec = gem.nameSpec or json.null,
				gemId = gem.gemId or json.null,
				skillId = gem.skillId or json.null,
				level = gem.level or json.null,
				quality = gem.quality or json.null,
				enabled = gem.enabled ~= false,
			}
		end
		groups[#groups + 1] = {
			index = i,
			label = group.label or json.null,
			enabled = group.enabled ~= false,
			slot = group.slot or json.null,
			gems = gems,
			isMainSkill = (build.mainSocketGroup == i),
		}
	end
	return { socketGroups = groups, mainSocketGroup = build.mainSocketGroup or json.null }
end

methods.add_socket_group = function(params)
	ensureBuildLoaded()
	local newGroup = {
		label = (params and params.label) or "",
		enabled = true,
		gemList = { },
	}
	if params and params.slot then
		newGroup.slot = params.slot
	end
	table.insert(build.skillsTab.socketGroupList, newGroup)
	if not build.mainSocketGroup or build.mainSocketGroup == 0 then
		build.mainSocketGroup = #build.skillsTab.socketGroupList
	end
	refreshBuild()
	return { ok = true, groupIndex = #build.skillsTab.socketGroupList }
end

methods.set_main_skill = function(params)
	ensureBuildLoaded()
	local index = tonumber(params and params.index)
	if not index then error("params.index is required", 0) end
	build.mainSocketGroup = index
	refreshBuild()
	return { ok = true }
end

local function requireGroup(groupIndex)
	local group = build.skillsTab.socketGroupList[tonumber(groupIndex)]
	if not group then error("unknown socket group index " .. tostring(groupIndex), 0) end
	return group
end

methods.set_gem = function(params)
	ensureBuildLoaded()
	if not params or not params.groupIndex or not params.gemIndex then
		error("params.groupIndex and params.gemIndex are required", 0)
	end
	local group = requireGroup(params.groupIndex)
	local gem = group.gemList[tonumber(params.gemIndex)]
	if not gem then error("unknown gem index " .. tostring(params.gemIndex), 0) end
	if params.level ~= nil then gem.level = tonumber(params.level) end
	if params.quality ~= nil then gem.quality = tonumber(params.quality) end
	if params.enabled ~= nil then gem.enabled = params.enabled end
	build.skillsTab:ProcessSocketGroup(group)
	refreshBuild()
	return { ok = true }
end

methods.add_gem = function(params)
	ensureBuildLoaded()
	if not params or not params.groupIndex or not (params.gemId or params.skillId) then
		error("params.groupIndex and params.gemId (or params.skillId) are required", 0)
	end
	local group = requireGroup(params.groupIndex)
	local gemInstance = {
		nameSpec = params.nameSpec or "",
		gemId = params.gemId,
		skillId = params.skillId,
		level = tonumber(params.level) or 1,
		quality = tonumber(params.quality) or 0,
		enabled = true,
	}
	table.insert(group.gemList, gemInstance)
	build.skillsTab:ProcessSocketGroup(group)
	refreshBuild()
	return { ok = true, gemIndex = #group.gemList }
end

methods.remove_gem = function(params)
	ensureBuildLoaded()
	if not params or not params.groupIndex or not params.gemIndex then
		error("params.groupIndex and params.gemIndex are required", 0)
	end
	local group = requireGroup(params.groupIndex)
	if not group.gemList[tonumber(params.gemIndex)] then
		error("unknown gem index " .. tostring(params.gemIndex), 0)
	end
	table.remove(group.gemList, tonumber(params.gemIndex))
	build.skillsTab:ProcessSocketGroup(group)
	refreshBuild()
	return { ok = true }
end

methods.list_valid_supports = function(params)
	ensureBuildLoaded()
	if not params or not params.groupIndex then
		error("params.groupIndex is required", 0)
	end
	local group = requireGroup(params.groupIndex)
	local activeSkill = group.displaySkillList and group.displaySkillList[group.mainActiveSkill or 1]
	local results = json.array({ })
	if not activeSkill then
		return { supports = results, note = "could not resolve an active skill for this group" }
	end
	for gemId, gemData in pairs(build.data.gems) do
		if gemData.grantedEffect and gemData.grantedEffect.support then
			local ok, supports = pcall(calcLib.canGrantedEffectSupportActiveSkill, gemData.grantedEffect, activeSkill)
			if ok and supports then
				results[#results + 1] = { gemId = gemId, name = gemData.name or gemId }
			end
		end
	end
	return { supports = results }
end

-- Cache of slot -> matching bundled unique items, built lazily on first
-- request per slot (data.uniques doesn't change during a session, and
-- parsing every raw unique's item text is comparatively expensive).
local uniqueSlotCache = { }
local function getUniquesForSlot(slotName)
	if uniqueSlotCache[slotName] then
		return uniqueSlotCache[slotName]
	end
	local matches = { }
	for _, list in pairs(data.uniques) do
		for _, raw in ipairs(list) do
			local ok = pcall(function()
				local item = new("Item"):Item(raw)
				item:BuildAndParseRaw()
				if item.base then
					local ok2, primarySlot = pcall(function() return item:GetPrimarySlot() end)
					if ok2 and primarySlot == slotName then
						matches[#matches + 1] = { name = item.name, raw = raw }
					end
				end
			end)
		end
	end
	uniqueSlotCache[slotName] = matches
	return matches
end

methods.list_uniques_for_slot = function(params)
	ensureBuildLoaded()
	if not params or not params.slot then error("params.slot is required", 0) end
	local matches = getUniquesForSlot(params.slot)
	local limit = tonumber(params.limit) or 60
	local out = json.array({ })
	for i = 1, math.min(limit, #matches) do
		out[i] = { name = matches[i].name, raw = matches[i].raw }
	end
	return { items = out, total = #matches }
end

methods.list_config_options = function()
	local varList = LoadModule("Modules/ConfigOptions")
	local options = json.array({ })
	for _, opt in ipairs(varList) do
		if opt.var then -- skip section-header entries, which carry no var/label/type
			local entry = { var = opt.var, label = opt.label, type = opt.type }
			if opt.list then
				local list = json.array({ })
				for _, e in ipairs(opt.list) do
					list[#list + 1] = { val = tostring(e.val), label = e.label }
				end
				entry.list = list
			end
			options[#options + 1] = entry
		end
	end
	return { options = options }
end

methods.get_config = function()
	ensureBuildLoaded()
	local configTab = build.configTab
	local input = configTab.configSets[configTab.activeConfigSetId].input
	local config = { }
	for key, value in pairs(input) do
		if isScalar(value) then
			config[key] = value
		end
	end
	return { config = config }
end

methods.set_config = function(params)
	ensureBuildLoaded()
	if not params or not params.var then error("params.var is required", 0) end
	local configTab = build.configTab
	local input = configTab.configSets[configTab.activeConfigSetId].input
	if params.value == nil or params.value == json.null then
		input[params.var] = nil
	else
		input[params.var] = params.value
	end
	configTab:BuildModList()
	refreshBuild()
	return { ok = true }
end

methods.sanity_check = function()
	ensureBuildLoaded()
	local output = build.calcsTab.mainOutput
	local warnings = json.array({ })
	local function warn(fmt, ...)
		warnings[#warnings + 1] = string.format(fmt, ...)
	end
	for _, res in ipairs({ "FireResist", "ColdResist", "LightningResist" }) do
		if output[res] and output[res] < 75 then
			warn("%s is %.0f%%, below the 75%% cap", res, output[res])
		end
	end
	if output.ChaosResist and output.ChaosResist < 0 then
		warn("ChaosResist is %.0f%%, negative", output.ChaosResist)
	end
	if output.Life and (build.characterLevel or 1) >= 30 and output.Life < 500 then
		warn("Life is %.0f, which looks very low for character level %d", output.Life, build.characterLevel or 0)
	end
	if output.EnergyShield and output.EnergyShield > 0 and output.Life and output.Life < 200 and not output.ChaosInoculation then
		warn("Low-life/CI-style build detected without full Chaos Inoculation coverage; verify chaos damage handling")
	end
	return { warnings = warnings }
end

-- ===========================================================================
-- JSON-RPC stdio loop
-- ===========================================================================

pcall(function() io.stdout:setvbuf("full") end)

while true do
	local line = io.read("*l")
	if line == nil then
		break
	end
	if line ~= "" then
		local decodeOk, request = pcall(json.decode, line)
		if not decodeOk or type(request) ~= "table" then
			writeFrame({ id = json.null, error = { message = "invalid JSON-RPC request: " .. tostring(request) } })
		else
			local id = request.id
			if id == nil then id = json.null end
			local method = methods[request.method]
			if not method then
				writeFrame({ id = id, error = { message = "unknown method: " .. tostring(request.method) } })
			else
				local callOk, result = pcall(method, request.params)
				if callOk then
					writeFrame({ id = id, result = result })
				else
					writeFrame({ id = id, error = { message = tostring(result) } })
				end
			end
		end
		collectgarbage("step", 200)
	end
end
