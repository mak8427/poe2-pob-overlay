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
--   * Deflate/Inflate are real (LuaJIT FFI + zlib, standard zlib/gzip framing
--     with raw deflate fallback) instead of no-op stubs -- Timeless Jewel data
--     and build import/export codes both depend on them.
--   * continuousIntegrationMode is left off, so ModCache.lua loads normally
--     (the original skips it for mod-parsing test isolation).
--   * Adds the JSON-RPC request loop and RPC method table at the bottom.

-- Resolve our own directory so we can dofile() our sibling json.lua
-- regardless of the process's current working directory (which must be
-- <pob-install>/src for Launch.lua's own relative dofile()s to resolve).
local scriptPath = (arg and arg[0]) or "pob_bridge.lua"
local scriptDir = scriptPath:match("^(.*)[/\\][^/\\]*$") or "."
local json = dofile(scriptDir .. "/json.lua")
local hasTableClear, tableClear = pcall(require, "table.clear")
if not hasTableClear then
	tableClear = function(t)
		for k in pairs(t) do
			t[k] = nil
		end
	end
end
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
pcall(io.output, io.stderr)

local function writeFrame(obj)
	local ok, encoded = pcall(json.encode, obj)
	if not ok then
		stderrPrint("[pob-mcp] json.encode failed: " .. tostring(encoded))
		local fallbackId = (type(obj) == "table" and obj.id ~= nil) and obj.id or json.null
		local okFallback, errFrame = pcall(json.encode, {
			id = fallbackId,
			error = { message = "response JSON encode failed: " .. tostring(encoded) },
		})
		encoded = okFallback and errFrame or '{"id":null,"error":{"message":"response JSON encode failed"}}'
	end
	io.stdout:write(encoded .. "\n")
	io.stdout:flush()
	return #encoded
end

local function rawLoadModule(fileName, ...)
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

local Craft = { }

Craft.BASE_FILES = {
	"axe", "bow", "claw", "coin", "crossbow", "dagger", "fishing", "flail",
	"focus", "mace", "spear", "staff", "sceptre", "sword", "talisman", "wand",
	"body", "gloves", "helmet", "boots", "shield", "quiver", "amulet", "ring",
	"belt", "jewel", "flask", "incursionlimb", "traptool",
}

function Craft.computeVersionFingerprint()
	local ver = (launch and launch.versionNumber) or nil
	if not ver then
		local mf = io.open("manifest.xml", "rb")
		if mf then
			local head = mf:read(1024) or ""
			mf:close()
			ver = head:match('<Version[^>]*number="([^"]+)"')
		end
	end
	ver = ver or "unknown"
	local bit = require("bit")
	local h = 0x811c9dc5
	local totalSize = 0
	local function feedStr(s)
		for i = 1, #s do
			h = bit.bxor(h, string.byte(s, i))
			h = bit.tobit(h * 0x01000193)
		end
	end
	local files = {
		"Data/ModItem.lua",
		"Data/ModVeiled.lua",
		"Data/ModBloodmarked.lua",
		"Data/ModJewel.lua",
		"Data/ModCorrupted.lua",
		"Data/ModFlask.lua",
		"Data/ModCharm.lua",
		"Data/ModAssassinCoin.lua",
		"Data/ModRunes.lua",
		"Data/Essence.lua",
		"Data/LiquidEmotions.lua",
		"Data/RenamedBases_1_0.lua",
		"Data/Bases/amulet.lua",
		"Data/Bases/axe.lua",
		"Data/Bases/belt.lua",
		"Data/Bases/body.lua",
		"Data/Bases/boots.lua",
		"Data/Bases/bow.lua",
		"Data/Bases/claw.lua",
		"Data/Bases/coin.lua",
		"Data/Bases/crossbow.lua",
		"Data/Bases/dagger.lua",
		"Data/Bases/fishing.lua",
		"Data/Bases/flail.lua",
		"Data/Bases/flask.lua",
		"Data/Bases/focus.lua",
		"Data/Bases/gloves.lua",
		"Data/Bases/helmet.lua",
		"Data/Bases/incursionlimb.lua",
		"Data/Bases/jewel.lua",
		"Data/Bases/mace.lua",
		"Data/Bases/quiver.lua",
		"Data/Bases/ring.lua",
		"Data/Bases/sceptre.lua",
		"Data/Bases/shield.lua",
		"Data/Bases/spear.lua",
		"Data/Bases/staff.lua",
		"Data/Bases/sword.lua",
		"Data/Bases/talisman.lua",
		"Data/Bases/traptool.lua",
		"Data/Bases/wand.lua",
	}
	local anyFound = false
	for _, rel in ipairs(files) do
		feedStr(rel)
		local f = io.open(rel, "rb")
		if f then
			anyFound = true
			local content = f:read("*a") or ""
			f:close()
			local size = #content
			totalSize = totalSize + size
			feedStr(":" .. tostring(size) .. ":")
			-- Fast sampled + length fingerprint (stride 17 bytes keeps < 2 ms across all data files)
			for i = 1, size, 17 do
				h = bit.bxor(h, string.byte(content, i))
				h = bit.tobit(h * 0x01000193)
			end
		else
			feedStr(":missing")
		end
	end
	if not anyFound then
		return ver
	end
	return string.format("%s-%d-%08x", ver, totalSize, bit.tobit(h) < 0 and (bit.tobit(h) + 4294967296) or bit.tobit(h))
end

function Craft.parseBaseAffixCaps(baseType, implicitText)
	local maxP, maxS = 3, 3
	if baseType == "Jewel" then
		maxP, maxS = 2, 2
	elseif baseType == "Flask" or baseType == "Charm" then
		maxP, maxS = 1, 1
	end
	if type(implicitText) == "string" and implicitText ~= "" then
		for line in implicitText:gmatch("[^\r\n]+") do
			local low = line:lower()
			local dp = low:match("([+-]%d+)%s+prefix%s+modifiers?%s+allowed")
			if dp then
				maxP = maxP + (tonumber(dp) or 0)
			end
			local ds = low:match("([+-]%d+)%s+suffix%s+modifiers?%s+allowed")
			if ds then
				maxS = maxS + (tonumber(ds) or 0)
			end
		end
	end
	if maxP < 0 then maxP = 0 end
	if maxS < 0 then maxS = 0 end
	return maxP, maxS
end

function Craft.inferEssenceTier(id, name)
	local s = (tostring(name or "") .. " " .. tostring(id or "")):lower()
	if s:find("corruptedessence", 1, true)
		or s:find("of hysteria", 1, true)
		or s:find("of delirium", 1, true)
		or s:find("of horror", 1, true)
		or s:find("of insanity", 1, true)
		or s:find("of the abyss", 1, true)
		or s:find("of the breach", 1, true)
	then
		return "Corrupted"
	elseif s:find("perfect ", 1, true) or s:find("perfectessence", 1, true) then
		return "Perfect"
	elseif s:find("greater ", 1, true) or s:find("greateressence", 1, true) then
		return "Greater"
	elseif s:find("lesser ", 1, true) or s:find("lesseressence", 1, true) then
		return "Lesser"
	end
	return "Normal"
end

function Craft.exportModTable(poolName, tbl, outMods)
	if type(tbl) ~= "table" then
		return
	end
	local ids = { }
	for id, entry in pairs(tbl) do
		if type(id) == "string" and type(entry) == "table" then
			ids[#ids + 1] = id
		end
	end
	table.sort(ids)
	for _, id in ipairs(ids) do
		local e = tbl[id]
		local stats = json.array({ })
		for i = 1, #e do
			if type(e[i]) == "string" then
				stats[#stats + 1] = e[i]
			end
		end
		-- Preserve EXACT weightKey / weightVal order for first-match tag evaluation!
		local wKeys = json.array({ })
		local wVals = json.array({ })
		if type(e.weightKey) == "table" then
			local wv = type(e.weightVal) == "table" and e.weightVal or { }
			for i = 1, #e.weightKey do
				wKeys[#wKeys + 1] = tostring(e.weightKey[i])
				wVals[#wVals + 1] = tonumber(wv[i]) or 0
			end
		end
		local modTags = json.array({ })
		if type(e.modTags) == "table" then
			for i = 1, #e.modTags do
				modTags[#modTags + 1] = tostring(e.modTags[i])
			end
		end
		local addedTags = json.array({ })
		if type(e.tags) == "table" then
			for i = 1, #e.tags do
				addedTags[#addedTags + 1] = tostring(e.tags[i])
			end
		end
		local hashes = json.array({ })
		if type(e.tradeHashes) == "table" then
			for h, _ in pairs(e.tradeHashes) do
				local hn = tonumber(h)
				if hn then
					hashes[#hashes + 1] = hn
				end
			end
			table.sort(hashes)
		end
		outMods[#outMods + 1] = {
			id = id,
			pool = poolName,
			affix = type(e.type) == "string" and e.type or "",
			name = type(e.affix) == "string" and e.affix or "",
			group = type(e.group) == "string" and e.group or "",
			level = tonumber(e.level) or 1,
			stats = stats,
			weightKeys = wKeys,
			weightVals = wVals,
			modTags = modTags,
			addedTags = addedTags,
			tradeHashes = hashes,
		}
	end
end

function Craft.buildCraftPoolPayload(itemBases, treeNodes)
	local pobVersion = Craft.computeVersionFingerprint()

	-- 1. Bases
	local bases = json.array({ })
	if type(itemBases) == "table" then
		local baseIds = { }
		for id, b in pairs(itemBases) do
			if type(id) == "string" and type(b) == "table" and type(b.name) == "string" and b.name ~= "" then
				baseIds[#baseIds + 1] = id
			end
		end
		table.sort(baseIds)
		for _, id in ipairs(baseIds) do
			local b = itemBases[id]
			local tags = json.array({ })
			if type(b.tags) == "table" then
				for tagName, enabled in pairs(b.tags) do
					if enabled then
						tags[#tags + 1] = tostring(tagName)
					end
				end
				table.sort(tags)
			end
			local maxP, maxS = Craft.parseBaseAffixCaps(b.type, b.implicit)
			local arm = type(b.armour) == "table" and b.armour or nil
			local wep = type(b.weapon) == "table" and b.weapon or nil
			local req = type(b.req) == "table" and b.req or nil
			bases[#bases + 1] = {
				id = id,
				name = b.name,
				type = type(b.type) == "string" and b.type or "",
				subType = type(b.subType) == "string" and b.subType or "",
				tags = tags,
				implicit = type(b.implicit) == "string" and b.implicit or "",
				maxPrefixes = maxP,
				maxSuffixes = maxS,
				armour = arm and (tonumber(arm.Armour) or 0) or 0,
				evasion = arm and (tonumber(arm.Evasion) or 0) or 0,
				energyShield = arm and (tonumber(arm.EnergyShield) or 0) or 0,
				block = arm and (tonumber(arm.BlockChance) or 0) or 0,
				physMin = wep and (tonumber(wep.PhysicalMin) or 0) or 0,
				physMax = wep and (tonumber(wep.PhysicalMax) or 0) or 0,
				aps = wep and (tonumber(wep.AttackRateBase) or 0) or 0,
				crit = wep and (tonumber(wep.CritChanceBase) or 0) or 0,
				reqLevel = req and (tonumber(req.level) or 0) or 0,
				socketLimit = tonumber(b.socketLimit) or 0,
				hidden = b.hidden == true,
			}
		end
	end

	-- 2. RenamedBases_1_0.lua
	local renamedBases = { }
	local okRen, renTbl = pcall(rawLoadModule, "Data/RenamedBases_1_0.lua")
	if okRen and type(renTbl) == "table" then
		for oldName, newName in pairs(renTbl) do
			if type(oldName) == "string" and type(newName) == "string" then
				renamedBases[oldName] = newName
			end
		end
	elseif data and type(data.renamedBases) == "table" then
		for oldName, newName in pairs(data.renamedBases) do
			if type(oldName) == "string" and type(newName) == "string" then
				renamedBases[oldName] = newName
			end
		end
	end
	renTbl = nil

	-- Pre-scan LiquidEmotions mod IDs so we can nil each Data/Mod*.lua table immediately
	-- after exporting it instead of holding all 8 raw mod tables in LuaJIT memory at once.
	local okEmo, emoTbl = pcall(rawLoadModule, "Data/LiquidEmotions.lua")
	local neededEmoModIds = { }
	if okEmo and type(emoTbl) == "table" then
		for _, e in pairs(emoTbl) do
			if type(e) == "table" and type(e.mods) == "table" then
				for _, affixMap in pairs(e.mods) do
					if type(affixMap) == "table" then
						for _, mid in pairs(affixMap) do
							if type(mid) == "string" then
								neededEmoModIds[mid] = true
							end
						end
					end
				end
			end
		end
	end
	local emoJewelStat = { }
	local emoItemStat = { }

	-- 3. Mods (streamed one file at a time via rawLoadModule to preserve tradeHashes & tags)
	local mods = json.array({ })
	local modSources = {
		{ "item", "Data/ModItem.lua", emoItemStat },
		{ "veiled", "Data/ModVeiled.lua", nil },
		{ "bloodmarked", "Data/ModBloodmarked.lua", nil },
		{ "jewel", "Data/ModJewel.lua", emoJewelStat },
		{ "corrupted", "Data/ModCorrupted.lua", nil },
		{ "flask", "Data/ModFlask.lua", nil },
		{ "charm", "Data/ModCharm.lua", nil },
		{ "assassincoin", "Data/ModAssassinCoin.lua", nil },
	}
	for i = 1, #modSources do
		local src = modSources[i]
		local okM, modTbl = pcall(rawLoadModule, src[2])
		if okM and type(modTbl) == "table" then
			if src[3] then
				local statCache = src[3]
				for mid, _ in pairs(neededEmoModIds) do
					local entry = modTbl[mid]
					if type(entry) == "table" and type(entry[1]) == "string" then
						statCache[mid] = entry[1]
					end
				end
			end
			Craft.exportModTable(src[1], modTbl, mods)
		end
		modTbl = nil
	end

	-- 4. Essences (Data/Essence.lua)
	local essences = json.array({ })
	local okEss, essTbl = pcall(rawLoadModule, "Data/Essence.lua")
	if okEss and type(essTbl) == "table" then
		local eIds = { }
		for id, e in pairs(essTbl) do
			if type(id) == "string" and type(e) == "table" then
				eIds[#eIds + 1] = id
			end
		end
		table.sort(eIds)
		for _, id in ipairs(eIds) do
			local e = essTbl[id]
			local modMap = { }
			if type(e.mods) == "table" then
				for slotKey, modId in pairs(e.mods) do
					if type(slotKey) == "string" and type(modId) == "string" then
						modMap[slotKey] = modId
					end
				end
			end
			essences[#essences + 1] = {
				id = id,
				name = type(e.name) == "string" and e.name or id,
				tier = Craft.inferEssenceTier(id, e.name),
				tierLevel = tonumber(e.tierLevel) or 1,
				essenceType = type(e.type) == "string" and e.type or "",
				mods = modMap,
			}
		end
	end
	essTbl = nil

	-- 5. Liquid Emotions (Data/LiquidEmotions.lua + Passive Tree Amulet Anoint recipes)
	local liquidEmotions = json.array({ })
	local shortToFullEmotion = { }
	if okEmo and type(emoTbl) == "table" then
		local emoIds = { }
		for id, e in pairs(emoTbl) do
			if type(id) == "string" and type(e) == "table" then
				emoIds[#emoIds + 1] = id
			end
		end
		table.sort(emoIds)
		for _, id in ipairs(emoIds) do
			local e = emoTbl[id]
			local emoName = type(e.name) == "string" and e.name or id
			if not e.radiusJewel then
				local lastWord = emoName:match("(%a+)$")
				if lastWord and not shortToFullEmotion[lastWord] then
					shortToFullEmotion[lastWord] = emoName
				end
			end
			local stats = json.array({ })
			local modsOut = { }
			if type(e.mods) == "table" then
				for jewelBase, affixMap in pairs(e.mods) do
					if type(affixMap) == "table" then
						local slotOut = { }
						for slotKind, mid in pairs(affixMap) do
							if type(mid) == "string" then
								slotOut[slotKind] = mid
								local statText = emoJewelStat[mid] or emoItemStat[mid] or mid
								stats[#stats + 1] = string.format("%s %s: %s", jewelBase, slotKind, statText)
							end
						end
						modsOut[jewelBase] = slotOut
					end
				end
			end
			table.sort(stats)
			liquidEmotions[#liquidEmotions + 1] = {
				name = emoName,
				notable = "",
				recipe = json.array({ emoName }),
				stats = stats,
				kind = "jewel",
				tierLevel = tonumber(e.tierLevel) or 1,
				radiusJewel = e.radiusJewel == true,
				mods = modsOut,
			}
		end
	end
	emoTbl = nil

	if type(treeNodes) == "table" then
		local seenNotables = { }
		local notableList = { }
		for _, node in pairs(treeNodes) do
			if type(node) == "table" and type(node.recipe) == "table" and #node.recipe > 0 then
				local nName = node.dn or node.name
				if type(nName) == "string" and nName ~= "" and not seenNotables[nName] then
					seenNotables[nName] = true
					local rec = json.array({ })
					for i = 1, #node.recipe do
						local r = tostring(node.recipe[i]):gsub("Oil$", "")
						rec[#rec + 1] = shortToFullEmotion[r] or r
					end
					local st = json.array({ })
					local srcStats = node.sd or node.stats
					if type(srcStats) == "table" then
						for i = 1, #srcStats do
							if type(srcStats[i]) == "string" then
								st[#st + 1] = srcStats[i]
							end
						end
					end
					notableList[#notableList + 1] = {
						name = nName,
						notable = nName,
						recipe = rec,
						stats = st,
						kind = "anoint",
					}
				end
			end
		end
		table.sort(notableList, function(a, b) return a.notable < b.notable end)
		for i = 1, #notableList do
			liquidEmotions[#liquidEmotions + 1] = notableList[i]
		end
	end
	treeNodes = nil

	-- 6. Runes / Soul Cores / Idols (Data/ModRunes.lua)
	local runes = json.array({ })
	local okRunes, runeTbl = pcall(rawLoadModule, "Data/ModRunes.lua")
	if okRunes and type(runeTbl) == "table" then
		local rNames = { }
		for rName, rSlots in pairs(runeTbl) do
			if type(rName) == "string" and type(rSlots) == "table" then
				rNames[#rNames + 1] = rName
			end
		end
		table.sort(rNames)
		for _, rName in ipairs(rNames) do
			local rSlots = runeTbl[rName]
			local slotsOut = { }
			for slotKey, sData in pairs(rSlots) do
				if type(slotKey) == "string" and type(sData) == "table" then
					local st = json.array({ })
					for i = 1, #sData do
						if type(sData[i]) == "string" then
							st[#st + 1] = sData[i]
						end
					end
					local bonded = json.array({ })
					if type(sData.bonded) == "table" then
						for i = 1, #sData.bonded do
							if type(sData.bonded[i]) == "string" then
								bonded[#bonded + 1] = sData.bonded[i]
							end
						end
					end
					local hashes = json.array({ })
					if type(sData.tradeHashes) == "table" then
						for h, _ in pairs(sData.tradeHashes) do
							local hn = tonumber(h)
							if hn then
								hashes[#hashes + 1] = hn
							end
						end
						table.sort(hashes)
					end
					slotsOut[slotKey] = {
						type = type(sData.type) == "string" and sData.type or "Rune",
						stats = st,
						bonded = bonded,
						levelReq = tonumber(sData.levelReq) or 0,
						limit = tonumber(sData.limit) or 0,
						localMod = sData.localMod == true,
						tradeHashes = hashes,
					}
				end
			end
			runes[#runes + 1] = {
				name = rName,
				slots = slotsOut,
			}
		end
	end
	runeTbl = nil

	return {
		ok = true,
		pobVersion = pobVersion,
		bases = bases,
		renamedBases = renamedBases,
		mods = mods,
		essences = essences,
		liquidEmotions = liquidEmotions,
		runes = runes,
	}
end

-- Ephemeral one-shot craft pool exporter (`luajit pob_bridge.lua --export-craft-pool`):
-- reads PoB 2's pure data Lua files directly without booting Launch.lua / PassiveTree /
-- Skills / ModCache, prints JSON to stdout, and exits immediately (~18 MiB peak, 0 MiB retained).
if type(arg) == "table" then
	for i = 1, #arg do
		if arg[i] == "--export-craft-pool" then
			local okRun, errRun = pcall(function()
				local itemBases = { }
				for _, btype in ipairs(Craft.BASE_FILES) do
					local okB, loader = pcall(rawLoadModule, "Data/Bases/" .. btype .. ".lua")
					if okB and type(loader) == "function" then
						loader(itemBases)
					end
				end
				local treeVer = "1_0"
				local gvChunk = loadfile("GameVersions.lua")
				if gvChunk then
					local gvEnv = { }
					setfenv(gvChunk, gvEnv)
					if pcall(gvChunk) and type(gvEnv.latestTreeVersion) == "string" and gvEnv.latestTreeVersion ~= "" then
						treeVer = gvEnv.latestTreeVersion
					end
				end
				local okTree, rawTree = pcall(rawLoadModule, "TreeData/" .. treeVer .. "/tree.lua")
				if (not okTree or type(rawTree) ~= "table") and treeVer ~= "1_0" then
					okTree, rawTree = pcall(rawLoadModule, "TreeData/1_0/tree.lua")
				end
				local treeNodes = (okTree and type(rawTree) == "table" and type(rawTree.nodes) == "table") and rawTree.nodes or nil
				local payload = Craft.buildCraftPoolPayload(itemBases, treeNodes)
				itemBases, rawTree, treeNodes = nil, nil, nil
				local encoded = json.encode(payload)
				io.stdout:write(encoded .. "\n")
				io.stdout:flush()
			end)
			if not okRun then
				stderrPrint("[pob-mcp] --export-craft-pool failed: " .. tostring(errRun))
				os.exit(1)
			end
			os.exit(0)
		end
	end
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

-- ===========================================================================
-- Headless memory & boot-time guards:
--   * Skip loading pure GUI / trade / flavour / icon modules that are never
--     touched during headless PoB 2 calculations.
--   * Strip unused .tradeHashes metadata from Data/Mod* immediately on load.
--   * Defer Data/Uniques/* and main.uniqueDB to an exact lazy loader so boot
--     never parses hundreds of uniques/rares, while Item:GetUniqueDBItem() and
--     list_uniques_for_slot remain 100% exact.
--   * Hook PassiveTree to skip building GUI connector quads, image handles,
--     and rendering-only node overlays while preserving all calculation,
--     pathing (linked/linkedId), and radius-jewel (nodesInRadius/x/y) data.
-- ===========================================================================

local deferUniquesLoad = true
local deferredUniqueModules = { }
local deferredUniqueGeneratedLoaded = false
local staticUniquesRawLoaded = false
local uniqueRawByTitle = nil
local uniqueLookupMiss = { }
local uniqueLookupActive = { }
local isBaseDBMutable

-- Consolidated bridge optimization & static hook state table (keeps top-level
-- locals well below LuaJIT's 200-local chunk limit and avoids per-compare closures).
local B = {
	allowCalcsPass = false,
	calcsTabPatched = false,
	passiveTreePatched = false,
	itemClassPatched = false,
	calcHooksPatched = false,
	cachedStaticModules = { },
	nodeModBuild = nil,
	nodeModRev = nil,
	nodeModWS = nil,
	nodeModKS = nil,
	nodeModList = nil,
	capturePreOffEnv = nil,
	capturedPreOffOut = nil,
	capturedPreOffConds = nil,
	capturedDefSkipSafe = false,
	skipPlayerDefEnv = nil,
	skipPlayerDefOut = nil,
	skipPlayerDefConds = nil,
	skipPlayerOffEnv = nil,
	captureMinionEnv = nil,
	captureMinionSkill = nil,
	capturedMinionSnap = nil,
	probeCaptureDefEnv = nil,
	probePreDefModDB = nil,
	probePreDefConds = nil,
	probePreDefOut = nil,
	emptyRunes = { },
	dummyNodeTargetSize = { width = 1, height = 1 },
	dummyTreeAsset = { handle = nil, width = 1, height = 1, found = false, [1] = 0, [2] = 0, [3] = 1, [4] = 1 },
	modFilesWithTradeHashes = {
		["Data/ModItem.lua"] = true,
		["Data/ModItemExclusive.lua"] = true,
		["Data/ModJewel.lua"] = true,
		["Data/ModVeiled.lua"] = true,
		["Data/ModFlask.lua"] = true,
		["Data/ModCharm.lua"] = true,
		["Data/ModCorrupted.lua"] = true,
		["Data/ModRunes.lua"] = true,
		["Data/ModBloodmarked.lua"] = true,
		["Data/ModAssassinCoin.lua"] = true,
		["Data/ModIncursionLimb.lua"] = true,
	},
	skippedBootDataModules = {
		["Data/ModItem.lua"] = true,
		["Data/ModItemExclusive.lua"] = true,
		["Data/ModVeiled.lua"] = true,
		["Data/ModFlask.lua"] = true,
		["Data/ModCharm.lua"] = true,
		["Data/ModAssassinCoin.lua"] = true,
		["Data/ModIncursionLimb.lua"] = true,
		["Data/ModJewel.lua"] = true,
		["Data/ModCorrupted.lua"] = true,
		["Data/ModBloodmarked.lua"] = true,
		["Data/Essence.lua"] = true,
		["Data/LiquidEmotions.lua"] = true,
		["Modules/CalcSections.lua"] = true,
	},
	evalModRemovalTplByWS = { },
	evalModRemovalTplBuild = nil,
	evalModRemovalTplRev = nil,
	generatedUniqueTitles = {
		["Against the Darkness"] = true,
		["From Nothing"] = true,
		["Prism of Belief"] = true,
		["Megalomaniac"] = true,
		["Flesh Crucible"] = true,
		["Grip of Kulemak"] = true,
		["Heart of the Well"] = true,
		["Loreweave"] = true,
	},
	noop = function() end,
	tryMallocTrim = function() end,
	uniqueModStatOrderBuilt = false,
	compareItemCount = 0,
	cachedBaseMutableSnap = nil,
	PARSE_MOD_CACHE_LIMIT = 2048,
	deferredItemModDefs = {
		{ key = "Item", file = "Data/ModItem.lua" },
		{ key = "Exclusive", file = "Data/ModItemExclusive.lua" },
		{ key = "Desecrated", file = "Data/ModVeiled.lua" },
		{ key = "Jewel", file = "Data/ModJewel.lua" },
		{ key = "Corruption", file = "Data/ModCorrupted.lua" },
		{ key = "Flask", file = "Data/ModFlask.lua" },
		{ key = "Charm", file = "Data/ModCharm.lua" },
		{ key = "Prospero's Coin", file = "Data/ModAssassinCoin.lua" },
		{ key = "IncursionLimb", file = "Data/ModIncursionLimb.lua" },
		{ key = "Bloodmarked", file = "Data/ModBloodmarked.lua" },
	},
	AFFIX_POOL_MOD_KEYS = {
		["Item"] = true,
		["Flask"] = true,
		["Charm"] = true,
		["Jewel"] = true,
		["Prospero's Coin"] = true,
		["IncursionLimb"] = true,
	},
	EXCLUSIVE_ONLY_KEYS = {
		["Exclusive"] = true,
	},
	MUTABLE_PLAYER_DB_KEYS = {
		["Multiplier:MomentumStacks"] = true,
		["EnergyShieldRecoup"] = true,
		["PhysicalEnergyShieldRecoup"] = true,
		["LightningEnergyShieldRecoup"] = true,
		["ColdEnergyShieldRecoup"] = true,
		["FireEnergyShieldRecoup"] = true,
		["ChaosEnergyShieldRecoup"] = true,
		["CrossbowBoltCount"] = true,
		["ReloadSpeed"] = true,
		["SkillAttackTime"] = true,
		["SpellDamageAppliesToAttacks"] = true,
		["PhysicalDamage"] = true,
		["Multiplier:BoltsReloadedPastFourSeconds"] = true,
		["Multiplier:BoltsReloadedPastEightSeconds"] = true,
	},
	MUTABLE_ENEMY_DB_KEYS = {
		["Multiplier:ImpaleStacks"] = true,
	},
}

local function stripModTradeHashes(tbl)
	if type(tbl) ~= "table" then
		return
	end
	for _, entry in pairs(tbl) do
		if type(entry) == "table" then
			entry.tradeHashes = nil
		end
	end
end

function B.rebindBuildItemAffixes()
	local b = mainObject and mainObject.main and mainObject.main.modes and mainObject.main.modes["BUILD"]
	if not (b and b.itemsTab and type(b.itemsTab.items) == "table" and data and type(data.itemMods) == "table") then
		return
	end
	for _, it in pairs(b.itemsTab.items) do
		if type(it) == "table" then
			if it.base and itemLib and type(itemLib.getAffixPool) == "function" then
				it.affixes = itemLib.getAffixPool(it.base)
			else
				it.affixes = data.itemMods.Item
			end
		end
	end
end

function B.loadItemModsIfNeeded(keyFilter)
	if not (data and type(data.itemMods) == "table") then
		return nil
	end
	local loaded = nil
	for i = 1, #B.deferredItemModDefs do
		local def = B.deferredItemModDefs[i]
		local k = def.key
		if (keyFilter == nil or keyFilter[k]) and type(data.itemMods[k]) == "table" and next(data.itemMods[k]) == nil then
			local okM, tblM = pcall(rawLoadModule, def.file)
			if okM and type(tblM) == "table" then
				stripModTradeHashes(tblM)
				-- Mirror Modules/Data.lua JewelRadius/AbyssModRadiusJewel prefix transform.
				if k == "Jewel" or k == "Desecrated" then
					for index, value in pairs(tblM) do
						if type(index) == "string" and type(value) == "table"
							and (index:find("JewelRadius", 1, true) or index:find("AbyssModRadiusJewel", 1, true))
							and value.nodeType and type(value[1]) == "string"
						then
							if value.nodeType == 1 then
								value[1] = "Small Passive Skills in Radius also grant " .. value[1]
							elseif value.nodeType == 2 then
								value[1] = "Notable Passive Skills in Radius also grant " .. value[1]
							end
						end
					end
				end
				data.itemMods[k] = tblM
				loaded = loaded or { }
				loaded[#loaded + 1] = k
			end
		end
	end
	if loaded then
		B.rebindBuildItemAffixes()
	end
	return loaded
end

function B.releaseTempItemMods(loadedKeys, skipGc)
	if not loadedKeys or #loadedKeys == 0 or not (data and type(data.itemMods) == "table") then
		return
	end
	for i = 1, #loadedKeys do
		data.itemMods[loadedKeys[i]] = { }
	end
	B.rebindBuildItemAffixes()
	if not skipGc then
		collectgarbage("collect")
		collectgarbage("collect")
		if B.tryMallocTrim then
			B.tryMallocTrim()
		end
	end
end

function B.buildHasCraftedItems()
	local b = mainObject and mainObject.main and mainObject.main.modes and mainObject.main.modes["BUILD"]
	if not (b and b.itemsTab and type(b.itemsTab.items) == "table") then
		return false
	end
	for _, it in pairs(b.itemsTab.items) do
		if type(it) == "table" and (it.crafted == true or (type(it.raw) == "string" and it.raw:find("Crafted:%s*true") ~= nil)) then
			return true
		end
	end
	return false
end

function B.xmlHasCraftedItems(xml)
	return type(xml) == "string" and xml:find("Crafted:%s*true") ~= nil
end

function B.rawTextNeedsExclusiveMods(raw)
	if B.uniqueModStatOrderBuilt or type(raw) ~= "string" then
		return false
	end
	local low = raw:sub(1, 256):lower()
	if not (low:find("rarity:%s*unique") or low:find("rarity:%s*relic")) then
		return false
	end
	return raw:find("{ ", 1, true) ~= nil
		or raw:find("{range:", 1, true) ~= nil
		or raw:find("%d%(%-?%d+%.?%d*%-%-?%d+%.?%d*%)") ~= nil
end

function B.saveBuildDB(tag)
	local b = mainObject and mainObject.main and mainObject.main.modes and mainObject.main.modes["BUILD"]
	local loadedTemp = nil
	if B.buildHasCraftedItems() then
		loadedTemp = B.loadItemModsIfNeeded(B.AFFIX_POOL_MOD_KEYS)
	end
	local ok, xmlOrErr = pcall(b.SaveDB, b, tag)
	if loadedTemp then
		B.releaseTempItemMods(loadedTemp)
	end
	if not ok then
		error(xmlOrErr, 0)
	end
	return xmlOrErr
end

function B.trimParseModCache(force)
	if not (modLib and type(modLib.parseModCache) == "table") then
		return
	end
	if force then
		tableClear(modLib.parseModCache)
		return
	end
	local count = 0
	for _ in pairs(modLib.parseModCache) do
		count = count + 1
		if count > B.PARSE_MOD_CACHE_LIMIT then
			tableClear(modLib.parseModCache)
			return
		end
	end
end

function B.cloneModTable(m)
	if type(m) ~= "table" then
		return m
	end
	local mc = { }
	for k, v in pairs(m) do
		mc[k] = v
	end
	return mc
end

function B.cloneModBucket(bucket)
	local out = { }
	for i = 1, #bucket do
		out[i] = B.cloneModTable(bucket[i])
	end
	return out
end

function B.isMutablePlayerModName(modName)
	if type(modName) ~= "string" then
		return false
	end
	return B.MUTABLE_PLAYER_DB_KEYS[modName] == true or modName:match("Leech$") ~= nil
end

function B.snapshotMutableBaseDB(playerDB, enemyDB)
	local pSnap, eSnap = nil, nil
	if playerDB and type(playerDB.mods) == "table" then
		for k, bucket in pairs(playerDB.mods) do
			if type(bucket) == "table" and #bucket > 0 and B.isMutablePlayerModName(k) then
				pSnap = pSnap or { }
				pSnap[k] = B.cloneModBucket(bucket)
			end
		end
	end
	if enemyDB and type(enemyDB.mods) == "table" then
		for k, bucket in pairs(enemyDB.mods) do
			if type(bucket) == "table" and #bucket > 0 and B.MUTABLE_ENEMY_DB_KEYS[k] then
				eSnap = eSnap or { }
				eSnap[k] = B.cloneModBucket(bucket)
			end
		end
	end
	if pSnap or eSnap then
		return { player = pSnap, enemy = eSnap }
	end
	return nil
end

function B.restoreMutableBaseDB(playerDB, enemyDB, snap)
	if not snap then
		return
	end
	if snap.player and playerDB and type(playerDB.mods) == "table" then
		for k, bucket in pairs(snap.player) do
			playerDB.mods[k] = B.cloneModBucket(bucket)
		end
	end
	if snap.enemy and enemyDB and type(enemyDB.mods) == "table" then
		for k, bucket in pairs(snap.enemy) do
			enemyDB.mods[k] = B.cloneModBucket(bucket)
		end
	end
end

function B.normalizeGroupIndexSet(raw)
	if type(raw) ~= "table" or raw == json.null then
		return nil
	end
	local set = nil
	local isArray = (#raw > 0 and type(raw[1]) == "number")
	if isArray then
		for i = 1, #raw do
			local idx = tonumber(raw[i])
			if idx then
				set = set or { }
				set[idx] = true
			end
		end
	else
		for k, v in pairs(raw) do
			if v then
				local idx = tonumber(k)
				if idx then
					set = set or { }
					set[idx] = true
				end
			end
		end
	end
	return set
end

function B.stripPostLoadUiControls(bld)
	if type(bld) ~= "table" then
		return
	end
	bld.xmlSectionList = nil
	if bld.configTab then
		local keptVarControls = { }
		if type(bld.configTab.varControls) == "table" then
			for k, ctrl in pairs(bld.configTab.varControls) do
				if type(k) == "string" and (k:sub(1, 5) == "enemy" or k == "resistancePenalty") then
					if type(ctrl) == "table" then
						ctrl.anchor = nil
						ctrl.tooltipFunc = nil
						ctrl.shown = nil
					end
					keptVarControls[k] = ctrl
				end
			end
		end
		bld.configTab.controls = { }
		bld.configTab.sectionList = { }
		bld.configTab.varControls = keptVarControls
		bld.configTab.customSection = nil
		bld.configTab.Draw = B.noop
	end
	if bld.calcsTab then
		local bd = bld.calcsTab.controls and bld.calcsTab.controls.breakdown or nil
		bld.calcsTab.controls = bd and { breakdown = bd } or { }
		bld.calcsTab.sectionList = { }
		bld.calcsTab.Draw = B.noop
	end
	if bld.importTab then
		local c = bld.importTab.controls
		if type(c) == "table" then
			bld.importTab.controls = {
				charImportTreeClearJewels = c.charImportTreeClearJewels,
				charImportItemsClearItems = c.charImportItemsClearItems,
				charImportItemsClearSkills = c.charImportItemsClearSkills,
				charImportItemsIgnoreWeaponSwap = c.charImportItemsIgnoreWeaponSwap,
				charSelectLeague = c.charSelectLeague,
				enablePartyExportBuffs = c.enablePartyExportBuffs,
				buildPlannerUseGeneratedItemText = c.buildPlannerUseGeneratedItemText,
			}
		end
		bld.importTab.RefreshBuildPlannerSets = B.noop
		bld.importTab.Draw = B.noop
	end
	if bld.treeTab then
		local c = bld.treeTab.controls
		if type(c) == "table" then
			bld.treeTab.controls = {
				versionSelect = c.versionSelect,
				specSelect = c.specSelect,
			}
		end
		bld.treeTab.Draw = B.noop
	end
	if bld.itemsTab then
		local c = bld.itemsTab.controls
		if type(c) == "table" then
			bld.itemsTab.controls = {
				specSelect = c.specSelect,
			}
		end
		bld.itemsTab.Draw = B.noop
	end
	if bld.skillsTab then
		bld.skillsTab.Draw = B.noop
	end
	if bld.notesTab then
		bld.notesTab.Draw = B.noop
	end
	if bld.partyTab then
		bld.partyTab.Draw = B.noop
	end
end

local function prunePassiveTreeGuiFields(tree)
	if type(tree) ~= "table" then
		return
	end
	tree.connectors = { }
	tree.ddsMap = { }
	tree.ddsCoords = { }
	tree.assets = { }
	tree.spriteMap = { }
	tree.spriteCoords = { }
	tree.nodeOverlay = { }
	tree.groups = { }
	if type(tree.nodes) == "table" then
		for _, node in pairs(tree.nodes) do
			if type(node) == "table" then
				node.overlay = nil
				node.nodeOverlay = nil
				node.targetSize = nil
				node.infoRecipe = nil
				node.connections = nil
				node.icon = nil
				node.inactiveIcon = nil
				node.activeIcon = nil
				node.activeEffectImage = nil
				node.flavourText = nil
				node.reminderText = nil
				node.rsq = nil
				node.size = nil
				node.angle = nil
				node.out = nil
				node["in"] = nil
				if type(node.group) == "table" then
					node.group.nodes = nil
					node.group.n = nil
					node.group.oo = nil
					node.group.orbits = nil
					node.group.background = nil
				end
			end
		end
	end
end

local function patchPassiveTreeClass()
	if B.passiveTreePatched then
		return
	end
	local cls = common and common.classes and common.classes["PassiveTree"]
	if type(cls) ~= "table" or type(cls.PassiveTree) ~= "function" then
		return
	end
	B.passiveTreePatched = true
	cls.LoadImage = function(self, imgName, imgData)
		if type(imgData) == "table" then
			imgData.handle = NewImageHandle()
			imgData.width = 1
			imgData.height = 1
		end
	end
	cls.BuildConnector = function()
		return nil
	end
	cls.GetNodeTargetSize = function()
		return B.dummyNodeTargetSize
	end
	cls.GetAssetByName = function()
		return B.dummyTreeAsset
	end
	local origCtor = cls.PassiveTree
	cls.PassiveTree = function(self, ...)
		local ret = origCtor(self, ...)
		prunePassiveTreeGuiFields(self)
		collectgarbage("collect")
		return ret
	end
end

local function patchCalcsTabClass()
	if B.calcsTabPatched then
		return
	end
	local cls = common and common.classes and common.classes["CalcsTab"]
	if type(cls) ~= "table" or type(cls.BuildOutput) ~= "function" then
		return
	end
	B.calcsTabPatched = true
	local origBuildOutput = cls.BuildOutput
	cls.BuildOutput = function(self, validateWeaponSets)
		local calcs = self.calcs
		local origBuildOut = calcs and calcs.buildOutput
		local origPerform = calcs and calcs.perform
		local origBuildActive = calcs and calcs.buildActiveSkill
		local origGetMisc = calcs and calcs.getMiscCalculator
		local skippedCalcs = false
		if calcs and type(origBuildOut) == "function" and not B.allowCalcsPass then
			calcs.buildOutput = function(b, mode, ...)
				if mode == "CALCS" and not B.allowCalcsPass then
					skippedCalcs = true
					return { player = { output = { BuffList = "", CombatList = "", CurseList = "" } } }
				end
				return origBuildOut(b, mode, ...)
			end
			-- Headless bridge never renders breakdown tooltips; skipping breakdown string
			-- generation during MAIN BuildOutput cuts both load_build_xml latency and RSS.
			if type(origPerform) == "function" then
				calcs.perform = function(envArg, skipEHP)
					if envArg and envArg.mode == "MAIN" then
						envArg.buildBreakdown = false
					end
					return origPerform(envArg, skipEHP)
				end
			end
			-- During MAIN BuildOutput's post-perform cost-warning loop (limitedProcessingFlags == nil),
			-- Calcs.lua runs a full initEnv+perform for every skill solely to build GUI cost-warning
			-- strings (*CostWarningList / EternalLifeWarning) that the headless bridge never exposes.
			-- Skip only that GUI-only pass (preserving Blight/Trigger calls where limitedProcessingFlags ~= nil).
			if type(origBuildActive) == "function" then
				calcs.buildActiveSkill = function(envArg, modeArg, skillArg, targetUUID, limitedProcessingFlags)
					if modeArg == "MAIN" and limitedProcessingFlags == nil then
						return
					end
					return origBuildActive(envArg, modeArg, skillArg, targetUUID, limitedProcessingFlags)
				end
			end
			-- Defer calcs.getMiscCalculator(build) lazily instead of running a duplicate full
			-- initEnv+perform+calcFullDPS pass and pinning a 54k-entry Env closure on every BuildOutput.
			-- Mirror getMiscCalculator's exact FullDPS nil semantics when #SkillDPS == 0.
			if type(origGetMisc) == "function" then
				calcs.getMiscCalculator = function(b)
					local mainOut = self.mainOutput
					local miscBase = { }
					if type(mainOut) == "table" then
						for k, v in pairs(mainOut) do
							miscBase[k] = v
						end
						if not (type(miscBase.SkillDPS) == "table" and #miscBase.SkillDPS > 0) then
							miscBase.SkillDPS = nil
							miscBase.FullDPS = nil
							miscBase.FullDotDPS = nil
						end
					end
					local realFunc = nil
					local lazyFunc = function(...)
						if not realFunc then
							realFunc = origGetMisc(b)
						end
						return realFunc(...)
					end
					return lazyFunc, miscBase
				end
			end
		end
		local ok, err = pcall(origBuildOutput, self, validateWeaponSets)
		if calcs then
			if origBuildOut then calcs.buildOutput = origBuildOut end
			if origPerform then calcs.perform = origPerform end
			if origBuildActive then calcs.buildActiveSkill = origBuildActive end
			if origGetMisc then calcs.getMiscCalculator = origGetMisc end
		end
		if not ok then
			error(err, 0)
		end
		self._bridgeCalcsStub = skippedCalcs
		if GlobalCache and GlobalCache.cachedData then
			if GlobalCache.cachedData.MAIN then
				if type(wipeTable) == "function" then wipeTable(GlobalCache.cachedData.MAIN) else GlobalCache.cachedData.MAIN = { } end
			end
			if GlobalCache.cachedData.CALCS then
				if type(wipeTable) == "function" then wipeTable(GlobalCache.cachedData.CALCS) else GlobalCache.cachedData.CALCS = { } end
			end
			if GlobalCache.cachedData.CALCULATOR then
				if type(wipeTable) == "function" then wipeTable(GlobalCache.cachedData.CALCULATOR) else GlobalCache.cachedData.CALCULATOR = { } end
			end
		end
	end
end

-- ===========================================================================
-- Hot-path Item / Calcs runtime accelerators (100% monomorphic & exact):
--   1. Item:ParseRaw fast-path: skips scanning & sorting all ~150 entries in
--      data.itemMods.Runes when the item being parsed has zero runes/runeModLines.
--   2. Static calcs.offence / calcs.defence / calcs.buildModListForNodeList
--      wrappers installed ONCE (never reassigned per compare so LuaJIT keeps
--      compiled traces warm without guard invalidations):
--      * Captures pre-offence player output snapshot cleanly.
--      * Captures pre-defence minion snapshot during baseline skill pass for
--        zero-initEnv/zero-perform direct minion evaluation on compare.
--      * Skips redundant player calcs.defence and pure-minion player calcs.offence
--        on secondary skills when provably identical.
--      * Caches buildModListForNodeList per build revision + weaponSet when no
--        radius jewels, granted passives, or tree overrides are active.
-- ===========================================================================

local function patchItemClass()
	if B.itemClassPatched then
		return
	end
	local cls = common and common.classes and common.classes["Item"]
	if type(cls) ~= "table" or type(cls.ParseRaw) ~= "function" or type(cls.GetSocketedAugmentTypes) ~= "function" then
		return
	end
	B.itemClassPatched = true
	local origParseRaw = cls.ParseRaw
	local origGetAugTypes = cls.GetSocketedAugmentTypes
	local parseRawDepth = 0
	local savedRunesTbl = nil

	cls.GetSocketedAugmentTypes = function(self)
		if parseRawDepth > 0 and savedRunesTbl == nil
			and type(self.runeModLines) == "table" and #self.runeModLines == 0
			and type(self.runes) == "table" and #self.runes == 0
			and data and data.itemMods and data.itemMods.Runes
			and data.itemMods.Runes ~= B.emptyRunes
		then
			savedRunesTbl = data.itemMods.Runes
			data.itemMods.Runes = B.emptyRunes
			return nil, nil
		end
		return origGetAugTypes(self)
	end

	cls.ParseRaw = function(self, raw, ...)
		local loadedExcl = nil
		if parseRawDepth == 0 and B.rawTextNeedsExclusiveMods(raw) then
			loadedExcl = B.loadItemModsIfNeeded(B.EXCLUSIVE_ONLY_KEYS)
		end
		parseRawDepth = parseRawDepth + 1
		local ok, err = pcall(origParseRaw, self, raw, ...)
		parseRawDepth = parseRawDepth - 1
		if parseRawDepth == 0 and savedRunesTbl ~= nil then
			if data and data.itemMods then
				data.itemMods.Runes = savedRunesTbl
			end
			savedRunesTbl = nil
		end
		if ok and self.advancedCopy and (self.rarity == "UNIQUE" or self.rarity == "RELIC")
			and not (self.UsesVersionedOrGroupedVariants and self:UsesVersionedOrGroupedVariants())
		then
			B.uniqueModStatOrderBuilt = true
		end
		if loadedExcl then
			B.releaseTempItemMods(loadedExcl, true)
		end
		if not ok then
			error(err, 0)
		end
	end
end

local function captureMinionSnapshotPreDefence(envArg, minion, activeSkill)
	if not envArg or not minion or not activeSkill or not minion.modDB or not minion.mainSkill then
		return nil
	end
	if minion.hostile or minion.uses or minion.itemSet then
		return nil
	end
	if activeSkill.skillData and (activeSkill.skillData.minionUseBowAndQuiver or activeSkill.skillData.minionLevelIsPlayerLevel) then
		return nil
	end
	local pModDB = envArg.modDB
	if not pModDB or envArg.talismanModList or envArg.theIronMass then
		return nil
	end
	if pModDB:Flag(nil, "StrengthAddedToMinions")
		or pModDB:Flag(nil, "HalfStrengthAddedToMinions")
		or pModDB:Flag(nil, "DexterityAddedToMinions")
		or pModDB:Flag(nil, "StrengthAddedToCompanions")
		or pModDB:Flag(nil, "DexterityAddedToCompanions")
		or pModDB:Flag(nil, "MinionAccuracyEqualsAccuracy")
		or pModDB:Flag(activeSkill.skillCfg, "FlasksApplyToMinion")
		or pModDB:Flag(activeSkill.skillCfg, "QuickSilverAppliesToAllies")
		or minion.modDB:Flag(nil, "ParentNonUniqueFlasksAppliedToYou")
		or (pModDB:Flag(nil, "Condition:CanLinkToMinions") and pModDB:Flag(nil, "Condition:LinkedToMinion"))
	then
		return nil
	end
	if envArg.partyMembers then
		if (envArg.partyMembers["Aura"] and next(envArg.partyMembers["Aura"]) ~= nil)
			or (envArg.partyMembers["Warcry"] and next(envArg.partyMembers["Warcry"]) ~= nil)
		then
			return nil
		end
	end
	if isBaseDBMutable and isBaseDBMutable(minion.modDB, nil) then
		return nil
	end
	if minion.modDB:HasMod("LIST", nil, "EnemyModifier")
		or minion.modDB:Flag(nil, "Condition:CanWither")
		or minion.modDB:Flag(nil, "ArcaneSurge")
	then
		return nil
	end
	if type(minion.activeSkillList) == "table" then
		for _, ms in ipairs(minion.activeSkillList) do
			if ms.buffList and #ms.buffList > 0 then
				return nil
			end
			local sf = ms.activeEffect and ms.activeEffect.statSet and ms.activeEffect.statSet.skillFlags
			if sf and (sf.curse or sf.hex or sf.mark) then
				return nil
			end
		end
	end
	local hasRallyingCry = false
	if envArg.player and type(envArg.player.activeSkillList) == "table" then
		for _, ps in ipairs(envArg.player.activeSkillList) do
			local ge = ps.activeEffect and ps.activeEffect.grantedEffect
			if ge and ge.name == "Rallying Cry" then
				hasRallyingCry = true
				break
			end
		end
	end
	-- Deep-copy minion.modDB buckets (read-only base layer) and pre-defence output/conditions/multipliers
	local snapDB = new("ModDB"):ModDB()
	for k, ml in pairs(minion.modDB.mods) do
		local bucket = { }
		for i = 1, #ml do
			bucket[i] = ml[i]
		end
		snapDB.mods[k] = bucket
	end
	local snapConds = { }
	for k, v in pairs(minion.modDB.conditions) do
		snapConds[k] = v
	end
	local snapMults = { }
	for k, v in pairs(minion.modDB.multipliers) do
		snapMults[k] = v
	end
	local snapPreOut = { }
	if type(minion.output) == "table" then
		for k, v in pairs(minion.output) do
			snapPreOut[k] = v
		end
	end
	local mSkill = minion.mainSkill
	local snapSkillMods = { }
	if mSkill.skillModList then
		for i = 1, #mSkill.skillModList do
			snapSkillMods[i] = mSkill.skillModList[i]
		end
	end
	local snapSkillFlags = { }
	local mStatSet = mSkill.activeEffect and mSkill.activeEffect.statSet
	if mStatSet and mStatSet.skillFlags then
		for k, v in pairs(mStatSet.skillFlags) do
			snapSkillFlags[k] = v
		end
	end
	local snapSkillData = { }
	if type(mSkill.skillData) == "table" then
		for k, v in pairs(mSkill.skillData) do
			snapSkillData[k] = v
		end
	end
	local buffKeys = { }
	local buffCount = 0
	if type(envArg.buffs) == "table" then
		for bk in pairs(envArg.buffs) do
			buffKeys[bk] = true
			buffCount = buffCount + 1
		end
	end
	return {
		modDB = snapDB,
		conditions = snapConds,
		multipliers = snapMults,
		preDefOutput = snapPreOut,
		minionType = minion.type,
		minionLevel = minion.level,
		minionData = minion.minionData,
		lifeTable = minion.lifeTable,
		hiddenDamageFixup = minion.hiddenDamageFixup,
		weaponData1 = minion.weaponData1,
		weaponData2 = minion.weaponData2,
		weaponRange1 = minion.weaponRange1,
		weaponRange2 = minion.weaponRange2,
		activeSkillList = minion.activeSkillList,
		mainSkill = mSkill,
		skillMods = snapSkillMods,
		skillFlags = snapSkillFlags,
		skillData = snapSkillData,
		warcryPower = envArg.player and envArg.player.output and envArg.player.output.WarcryPower or 0,
		buffKeys = buffKeys,
		buffCount = buffCount,
		hasRallyingCry = hasRallyingCry,
	}
end

local function patchCalcsRuntimeHooks()
	if B.calcHooksPatched then
		return
	end
	local calcs = package.loaded["Modules.CalcBase"]
	if type(calcs) ~= "table" then
		return
	end
	B.calcHooksPatched = true

	if type(calcs.buildModListForNodeList) == "function" then
		local origBuild = calcs.buildModListForNodeList
		calcs.buildModListForNodeList = function(env, nodeList, finishJewels, includeKeystoneMods)
			if env and env.mode == "CALCULATOR"
				and nodeList == env.allocNodes
				and (not env.radiusJewelList or #env.radiusJewelList == 0)
				and (not env.extraRadiusNodeList or next(env.extraRadiusNodeList) == nil)
				and (not env.grantedPassives or next(env.grantedPassives) == nil)
				and (not env.override or (env.override.addNodes == nil and env.override.removeNodes == nil and env.override.spec == nil))
			then
				local b = env.build
				local rev = b and b.outputRevision or 0
				local ws = env.weaponSet
				local ks = includeKeystoneMods and true or false
				if B.nodeModBuild == b and B.nodeModRev == rev and B.nodeModWS == ws and B.nodeModKS == ks and B.nodeModList then
					return B.nodeModList
				end
				local preExplode = env.explodeSources and #env.explodeSources or 0
				local res = origBuild(env, nodeList, finishJewels, includeKeystoneMods)
				local postExplode = env.explodeSources and #env.explodeSources or 0
				if res and postExplode == preExplode then
					B.nodeModBuild = b
					B.nodeModRev = rev
					B.nodeModWS = ws
					B.nodeModKS = ks
					B.nodeModList = res
				end
				return res
			end
			return origBuild(env, nodeList, finishJewels, includeKeystoneMods)
		end
	end

	if type(calcs.defence) == "function" then
		local origDefence = calcs.defence
		calcs.defence = function(envArg, actorArg)
			if B.probeCaptureDefEnv ~= nil and envArg == B.probeCaptureDefEnv and actorArg == envArg.player then
				B.probeCaptureDefEnv = nil
				B.probePreDefModDB = actorArg.modDB
				local cCopy = { }
				for k, v in pairs(actorArg.modDB.conditions) do cCopy[k] = v end
				B.probePreDefConds = cCopy
				local oCopy = { }
				for k, v in pairs(actorArg.output) do oCopy[k] = v end
				B.probePreDefOut = oCopy
				local childDB = new("ModDB"):ModDB(B.probePreDefModDB)
				childDB.actor = actorArg
				for k, v in pairs(cCopy) do childDB.conditions[k] = v end
				actorArg.modDB = childDB
				envArg.modDB = childDB
				local ms = actorArg.mainSkill
				if ms and ms.baseSkillModList then
					ms.baseSkillModList.parent = childDB
				end
			end
			if B.captureMinionEnv ~= nil and envArg == B.captureMinionEnv and actorArg == envArg.minion and B.capturedMinionSnap == nil then
				B.capturedMinionSnap = captureMinionSnapshotPreDefence(envArg, actorArg, B.captureMinionSkill)
			end
			if B.skipPlayerDefEnv ~= nil and envArg == B.skipPlayerDefEnv and actorArg == envArg.player
				and not actorArg.modDB:GetCondition("ArcaneSurge")
			then
				local dst = actorArg.output
				for k, v in pairs(B.skipPlayerDefOut) do
					dst[k] = v
				end
				if B.skipPlayerDefConds then
					local dc = actorArg.modDB.conditions
					for ck, cv in pairs(B.skipPlayerDefConds) do
						dc[ck] = cv
					end
				end
				return
			end
			return origDefence(envArg, actorArg)
		end
	end

	if type(calcs.offence) == "function" then
		local origOffence = calcs.offence
		calcs.offence = function(envArg, actorArg, skillArg)
			if B.skipPlayerOffEnv ~= nil and envArg == B.skipPlayerOffEnv and actorArg == envArg.player then
				return
			end
			if B.capturePreOffEnv ~= nil and envArg == B.capturePreOffEnv and actorArg == envArg.player
				and B.capturedPreOffOut == nil and type(actorArg.output) == "table"
			then
				local snap = { }
				for k, v in pairs(actorArg.output) do
					snap[k] = v
				end
				B.capturedPreOffOut = snap
				local db = actorArg.modDB
				if db then
					local c = db.conditions
					B.capturedPreOffConds = {
						FullLife = c["FullLife"],
						LowLife = c["LowLife"],
						LowMana = c["LowMana"],
						LowEnergyShield = c["LowEnergyShield"],
						LowSpirit = c["LowSpirit"],
					}
					B.capturedDefSkipSafe = (not db:GetCondition("ArcaneSurge"))
						and (not db:HasMod("LIST", nil, "GrantReservedLifeAsAura", "GrantReservedManaAsAura", "GrantReservedSpiritAsAura"))
				end
			end
			return origOffence(envArg, actorArg, skillArg)
		end
	end
end

local function ensureCalcsOutputForSave()
	if build and build.calcsTab and build.calcsTab._bridgeCalcsStub and build.calcsTab.calcs then
		B.allowCalcsPass = true
		local ok, calcsEnv = pcall(build.calcsTab.calcs.buildOutput, build, "CALCS")
		B.allowCalcsPass = false
		if ok and calcsEnv and calcsEnv.player and calcsEnv.player.output then
			build.calcsTab.calcsOutput = {
				BuffList = calcsEnv.player.output.BuffList or "",
				CombatList = calcsEnv.player.output.CombatList or "",
				CurseList = calcsEnv.player.output.CurseList or "",
			}
			build.calcsTab.calcsEnv = nil
			build.calcsTab._bridgeCalcsStub = false
		end
		if GlobalCache and GlobalCache.cachedData and GlobalCache.cachedData.CALCS then
			if type(wipeTable) == "function" then wipeTable(GlobalCache.cachedData.CALCS) else GlobalCache.cachedData.CALCS = { } end
		end
	end
end

local function indexRawUniqueList(list)
	if type(list) ~= "table" or not uniqueRawByTitle then
		return
	end
	for _, raw in ipairs(list) do
		if type(raw) == "string" then
			local title = raw:match("^%s*([^\r\n]+)")
			if title then
				title = title:gsub("%s+$", "")
				local bucket = uniqueRawByTitle[title]
				if not bucket then
					uniqueRawByTitle[title] = { raw }
				else
					bucket[#bucket + 1] = raw
				end
			end
		end
	end
end

local function ensureStaticUniquesRawLoaded()
	if staticUniquesRawLoaded then
		return
	end
	staticUniquesRawLoaded = true
	uniqueRawByTitle = uniqueRawByTitle or { }
	if not data then
		return
	end
	data.uniques = data.uniques or { }
	local prevDefer = deferUniquesLoad
	deferUniquesLoad = false
	for _, entry in ipairs(deferredUniqueModules) do
		if entry.kind == "type" then
			local ok, list = pcall(rawLoadModule, entry.file)
			if ok and type(list) == "table" then
				data.uniques[entry.key] = list
				indexRawUniqueList(list)
			end
		elseif entry.kind == "new" then
			pcall(rawLoadModule, entry.file)
			if type(data.uniques.new) == "table" then
				indexRawUniqueList(data.uniques.new)
			end
		end
	end
	deferUniquesLoad = prevDefer
end

local function ensureGeneratedUniquesRawLoaded()
	if deferredUniqueGeneratedLoaded then
		return
	end
	deferredUniqueGeneratedLoaded = true
	ensureStaticUniquesRawLoaded()
	local prevDefer = deferUniquesLoad
	deferUniquesLoad = false
	-- Temporarily materialize Exclusive/Jewel mods if stubbed at boot so Generated.lua
	-- can construct Against the Darkness / From Nothing / Megalomaniac accurately, then drop them.
	local loadedTempExcl, loadedTempJewel = false, false
	if data and type(data.itemMods) == "table" then
		if type(data.itemMods.Exclusive) == "table" and next(data.itemMods.Exclusive) == nil then
			local okE, tblE = pcall(rawLoadModule, "Data/ModItemExclusive.lua")
			if okE and type(tblE) == "table" then
				data.itemMods.Exclusive = tblE
				loadedTempExcl = true
			end
		end
		if type(data.itemMods.Jewel) == "table" and next(data.itemMods.Jewel) == nil then
			local okJ, tblJ = pcall(rawLoadModule, "Data/ModJewel.lua")
			if okJ and type(tblJ) == "table" then
				data.itemMods.Jewel = tblJ
				loadedTempJewel = true
			end
		end
	end
	for _, entry in ipairs(deferredUniqueModules) do
		if entry.kind == "generated" then
			pcall(rawLoadModule, entry.file)
			if data and data.uniques and type(data.uniques.generated) == "table" then
				indexRawUniqueList(data.uniques.generated)
			end
		end
	end
	if data and type(data.itemMods) == "table" then
		if loadedTempExcl then data.itemMods.Exclusive = { } end
		if loadedTempJewel then data.itemMods.Jewel = { } end
	end
	deferUniquesLoad = prevDefer
	if loadedTempExcl or loadedTempJewel then
		collectgarbage("collect")
	end
end

local function ensureAllUniquesRawLoaded()
	ensureStaticUniquesRawLoaded()
	ensureGeneratedUniquesRawLoaded()
end

local function installLazyUniqueDB()
	local m = mainObject and mainObject.main
	if not m then
		return
	end
	if type(m.onFrameFuncs) == "table" then
		m.onFrameFuncs["LoadItems"] = nil
	end
	if type(m.rareDB) == "table" then
		m.rareDB.list = { }
		m.rareDB.loading = nil
	end
	if type(m.uniqueDB) == "table" then
		m.uniqueDB.list = { }
		m.uniqueDB.loading = nil
		setmetatable(m.uniqueDB.list, {
			__index = function(tbl, key)
				if type(key) ~= "string" or uniqueLookupMiss[key] or uniqueLookupActive[key] then
					return nil
				end
				local title = key:match("^(.-),%s+") or key
				ensureStaticUniquesRawLoaded()
				local raws = uniqueRawByTitle and uniqueRawByTitle[title]
				if not raws and B.generatedUniqueTitles[title] then
					ensureGeneratedUniquesRawLoaded()
					raws = uniqueRawByTitle and uniqueRawByTitle[title]
				end
				if not raws then
					uniqueLookupMiss[key] = true
					return nil
				end
				uniqueLookupActive[key] = true
				local found = nil
				for _, raw in ipairs(raws) do
					local ok, newItem = pcall(function()
						local it = new("Item"):Item(raw, "UNIQUE", true)
						if it and it.base then
							if itemLib and itemLib.addRuneforgingBaseVariants then
								itemLib.addRuneforgingBaseVariants(it)
							end
							return it
						end
						return nil
					end)
					if ok and newItem then
						rawset(tbl, newItem.name, newItem)
						if newItem.name == key then
							found = newItem
						elseif not found and newItem.title == title then
							found = newItem
						end
					end
				end
				uniqueLookupActive[key] = nil
				if found then
					rawset(tbl, key, found)
					return found
				end
				uniqueLookupMiss[key] = true
				return nil
			end,
		})
	end
end

function LoadModule(fileName, ...)
	if not fileName:match("%.lua") then
		fileName = fileName .. ".lua"
	end
	-- Skip strictly headless-unused GUI / trade / flavour / icon data modules
	if fileName == "Data/Rares.lua"
		or fileName == "Data/FlavourText.lua"
		or fileName == "Data/Assets.lua"
		or fileName == "Data/Skills/SkillAssets.lua"
		or fileName == "Data/ModMap.lua"
		or fileName == "Classes/CompareBuySimilar.lua"
		or (deferUniquesLoad and B.skippedBootDataModules[fileName])
	then
		return { }
	end
	if fileName == "Data/WorldAreas.lua" then
		return function() end
	end
	if fileName == "Classes/CompareTab.lua" then
		if type(newClass) == "function" then
			local cls = newClass("CompareTab")
			function cls:CompareTab(bld) self.build = bld; return self end
			function cls:Draw() end
			function cls:Shutdown() end
		end
		return
	end
	if fileName == "Classes/TradeQuery.lua" then
		if type(newClass) == "function" then
			local cls = newClass("TradeQuery")
			function cls:TradeQuery(itemsTab)
				self.itemsTab = itemsTab
				if itemsTab then itemsTab.leagueDropList = { } end
				self.statSortSelectionList = { }
				self.controls = { }
				return self
			end
			function cls:PriceItem() end
		end
		return
	end
	-- Defer Data/Uniques/* during boot; loaded lazily on demand for GetUniqueDBItem/list_uniques_for_slot
	if deferUniquesLoad and fileName:sub(1, 13) == "Data/Uniques/" then
		if fileName == "Data/Uniques/Special/Generated.lua" then
			deferredUniqueModules[#deferredUniqueModules + 1] = { kind = "generated", file = fileName }
			return nil
		elseif fileName == "Data/Uniques/Special/New.lua" then
			deferredUniqueModules[#deferredUniqueModules + 1] = { kind = "new", file = fileName }
			return nil
		elseif fileName == "Data/Uniques/Special/race.lua" then
			deferredUniqueModules[#deferredUniqueModules + 1] = { kind = "type", key = "race", file = fileName }
			return { }
		else
			local ukey = fileName:match("^Data/Uniques/([^/]+)%.lua$")
			if ukey then
				deferredUniqueModules[#deferredUniqueModules + 1] = { kind = "type", key = ukey, file = fileName }
				return { }
			end
		end
	end
	-- Reuse already-loaded passive tree when Generated.lua is lazily loaded
	if fileName:match("^TreeData/[^/]+/tree%.lua$") and main and main.tree then
		local ver = fileName:match("^TreeData/([^/]+)/tree%.lua$")
		if ver and main.tree[ver] then
			return main.tree[ver]
		end
	end
	-- Reuse already-loaded Data/ModVeiled when Generated.lua is lazily loaded
	if fileName == "Data/ModVeiled.lua" and data and data.itemMods and type(data.itemMods.Desecrated) == "table" and next(data.itemMods.Desecrated) ~= nil then
		return data.itemMods.Desecrated
	end
	-- Cache immutable module definitions across repeated Build:Init / load_build_xml calls
	if fileName == "Modules/Calcs.lua" and B.cachedStaticModules[fileName] then
		return B.cachedStaticModules[fileName]
	end
	if (fileName == "Modules/CalcSections.lua" or fileName == "Modules/BuildDisplayStats.lua") and B.cachedStaticModules[fileName] then
		return B.cachedStaticModules[fileName]
	end
	local func, err = loadfile(fileName)
	if not func then
		error("LoadModule() error loading '"..fileName.."': "..err)
	end
	local r1, r2, r3, r4
	if fileName == "Classes/ItemsTab.lua" and data and data.itemMods and type(data.itemMods.Runes) == "table" then
		-- ItemsTab.lua top-level loop runs modLib.parseMod() on every rune/slot entry (~320 ms)
		-- solely to populate GUI rune dropdowns and Martial Artist Chakra runeSlots.
		-- Keep all Chakra-eligible entries intact so SocketRunesOnCharacter builds work 100%
		-- identically, then restore the full data.itemMods.Runes immediately on return.
		local savedRunes = data.itemMods.Runes
		local chakraSlots = { helmet = true, ["body armour"] = true, gloves = true, boots = true, armour = true }
		local filteredRunes = { }
		for rName, rMods in pairs(savedRunes) do
			if type(rMods) == "table" then
				local sub = nil
				for st, rm in pairs(rMods) do
					if type(rm) == "table" and rm.canSocketInChakraSlots and not rm.isSocketBound and chakraSlots[st] then
						sub = sub or { }
						sub[st] = rm
					end
				end
				if sub then
					filteredRunes[rName] = sub
				end
			end
		end
		data.itemMods.Runes = filteredRunes
		local okLoad, a1, a2, a3, a4 = pcall(func, ...)
		data.itemMods.Runes = savedRunes
		if not okLoad then
			error(a1, 0)
		end
		r1, r2, r3, r4 = a1, a2, a3, a4
	else
		r1, r2, r3, r4 = func(...)
	end
	if B.modFilesWithTradeHashes[fileName] then
		stripModTradeHashes(r1)
	elseif fileName == "Modules/Data.lua" then
		-- Drop GUI-only base search lists once Data.lua finishes building them, and keep
		-- Generated.lua's Spectre/Companion gem name normalization even while uniques stay deferred.
		if data then
			data.itemBaseLists = { }
			data.itemBaseTypeList = { }
			if type(data.gems) == "table" then
				for _, gemData in pairs(data.gems) do
					if type(gemData) == "table" and type(gemData.name) == "string" then
						if gemData.name:find("Spectre: {0}", 1, true) or gemData.name:find("Companion: {0}", 1, true) then
							gemData.name = gemData.name
								:gsub("Spectre: {0}", "Summon Spectre")
								:gsub("Companion: {0}", "Tamed Companion")
						end
					end
				end
			end
		end
		collectgarbage("collect")
	elseif fileName == "Modules/Calcs.lua" then
		B.cachedStaticModules[fileName] = r1
		patchCalcsRuntimeHooks()
	elseif fileName == "Modules/CalcSections.lua" or fileName == "Modules/BuildDisplayStats.lua" then
		B.cachedStaticModules[fileName] = r1
	elseif fileName == "Classes/Item.lua" then
		patchItemClass()
	elseif fileName == "Classes/PassiveTree.lua" then
		patchPassiveTreeClass()
	elseif fileName == "Classes/PassiveTreeView.lua" then
		local vcls = common and common.classes and common.classes["PassiveTreeView"]
		if type(vcls) == "table" then
			vcls.Draw = function() end
		end
	elseif fileName == "Classes/CalcsTab.lua" then
		patchCalcsTabClass()
	end
	return r1, r2, r3, r4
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
	-- Skip 2.2+ MB trade-site stats table (only used by PoB's GUI Trade Browser)
	if name == "Data.TradeSiteStats" or name == "Data/TradeSiteStats" then
		return { }
	end
	return l_require(name)
end

-- ===========================================================================
-- Real Deflate/Inflate via LuaJIT FFI + zlib.
--
-- Standard zlib (wbits=15) / gzip (wbits=31 when isGzip=true) framing for
-- Deflate; Inflate auto-detects zlib/gzip (wbits=47) first and falls back to
-- raw deflate (wbits=-15) only on Z_DATA_ERROR (-3). Returns (nil, err) on
-- failure (never "") so PoB's DataLegionLookUpTableHelper.lua never overwrites
-- .bin files with 0 bytes.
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
		if explicit and explicit ~= "" then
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
local Z_DATA_ERROR = -3
local ZLIB_VERSION = "1.2.11" -- only the major digit is actually checked by zlib
local MAX_INFLATE_BYTES = 32 * 1024 * 1024 -- 32 MiB zip-bomb guard

local function ffiDeflate(data, isGzip)
	if not zlib then return nil, "zlib is not available on this system" end
	if type(data) ~= "string" or #data == 0 then
		return nil, "empty input"
	end
	local strm = ffi.new("pob_mcp_z_stream")
	local wbits = isGzip and 31 or 15
	local ret = zlib.deflateInit2_(strm, 9, Z_DEFLATED, wbits, 8, 0, ZLIB_VERSION, ffi.sizeof(strm))
	if ret ~= Z_OK then
		return nil, "deflateInit2_ failed: code " .. tostring(ret)
	end
	ffi.gc(strm, zlib.deflateEnd)
	local len = #data
	local inBuf = ffi.new("uint8_t[?]", len + 1)
	ffi.copy(inBuf, data, len)
	strm.next_in = inBuf
	strm.avail_in = len
	local bufSize = 65536
	local outBuf = ffi.new("uint8_t[?]", bufSize)
	local chunks = { }
	repeat
		strm.next_out = outBuf
		strm.avail_out = bufSize
		ret = zlib.deflate(strm, Z_FINISH)
		if ret < Z_OK then
			ffi.gc(strm, nil)
			zlib.deflateEnd(strm)
			return nil, "deflate failed: code " .. tostring(ret)
		end
		local have = bufSize - strm.avail_out
		if have > 0 then
			chunks[#chunks + 1] = ffi.string(outBuf, have)
		end
	until ret == Z_STREAM_END
	ffi.gc(strm, nil)
	zlib.deflateEnd(strm)
	return table.concat(chunks)
end

local function ffiInflateWithWbits(data, wbits)
	local strm = ffi.new("pob_mcp_z_stream")
	local ret = zlib.inflateInit2_(strm, wbits, ZLIB_VERSION, ffi.sizeof(strm))
	if ret ~= Z_OK then
		return nil, "inflateInit2_ failed: code " .. tostring(ret), ret
	end
	ffi.gc(strm, zlib.inflateEnd)
	local len = #data
	local inBuf = ffi.new("uint8_t[?]", len + 1)
	ffi.copy(inBuf, data, len)
	strm.next_in = inBuf
	strm.avail_in = len
	local bufSize = 65536
	local outBuf = ffi.new("uint8_t[?]", bufSize)
	local chunks = { }
	local totalOut = 0
	local have = 0
	local iterations = 0
	repeat
		strm.next_out = outBuf
		strm.avail_out = bufSize
		ret = zlib.inflate(strm, Z_NO_FLUSH)
		if ret ~= Z_OK and ret ~= Z_STREAM_END then
			ffi.gc(strm, nil)
			zlib.inflateEnd(strm)
			return nil, "inflate failed: code " .. tostring(ret), ret
		end
		have = bufSize - strm.avail_out
		if have > 0 then
			totalOut = totalOut + have
			if totalOut > MAX_INFLATE_BYTES then
				ffi.gc(strm, nil)
				zlib.inflateEnd(strm)
				return nil, "decompressed size exceeds limit", -1
			end
			chunks[#chunks + 1] = ffi.string(outBuf, have)
		end
		iterations = iterations + 1
		if iterations > 100000 then
			ffi.gc(strm, nil)
			zlib.inflateEnd(strm)
			return nil, "inflate: too many iterations, aborting (likely corrupt input)", -1
		end
	until ret == Z_STREAM_END or (strm.avail_in == 0 and have == 0)
	ffi.gc(strm, nil)
	zlib.inflateEnd(strm)
	if ret ~= Z_STREAM_END then
		return nil, "inflate failed: truncated or incomplete stream (code " .. tostring(ret) .. ")", ret
	end
	return table.concat(chunks), nil, ret
end

local function ffiInflate(data)
	if not zlib then return nil, "zlib is not available on this system" end
	if type(data) ~= "string" or #data == 0 then
		return nil, "empty input"
	end
	-- Auto-detect standard zlib (15) and gzip (31) via 15 + 32 = 47 first.
	local out, err, code = ffiInflateWithWbits(data, 47)
	if out ~= nil then
		return out
	end
	-- Fall back to raw deflate (-15) only on Z_DATA_ERROR (-3) for legacy streams.
	if code == Z_DATA_ERROR then
		local rawOut, rawErr = ffiInflateWithWbits(data, -15)
		if rawOut ~= nil then
			return rawOut
		end
		return nil, rawErr
	end
	return nil, err
end

function Deflate(data, isGzip)
	local ok, result, err = pcall(ffiDeflate, data, isGzip)
	if ok and result ~= nil then
		return result
	end
	local msg = ok and err or result
	stderrPrint("[pob-mcp] Deflate failed: " .. tostring(msg))
	return nil, tostring(msg)
end
function Inflate(data)
	local ok, result, err = pcall(ffiInflate, data)
	if ok and result ~= nil then
		return result
	end
	local msg = ok and err or result
	stderrPrint("[pob-mcp] Inflate failed: " .. tostring(msg))
	return nil, tostring(msg)
end

-- ===========================================================================
-- Boot Path of Building
-- ===========================================================================

local tryMallocTrim = function() end
if ffiOk then
	local trimOk = pcall(ffi.cdef, "int malloc_trim(size_t pad);")
	if trimOk then
		tryMallocTrim = function()
			pcall(ffi.C.malloc_trim, 0)
		end
	end
end
B.tryMallocTrim = tryMallocTrim

local bootOk, bootErr = pcall(function()
	dofile("Launch.lua")
	-- Launch.lua sets collectgarbage("setpause", 400), which lets transient
	-- boot data inflate VmRSS/VmHWM before the first GC cycle runs.
	-- Tighten pause before OnInit/OnFrame so transient loader chunks are reclaimed
	-- during boot, cutting steady-state process RSS/HWM significantly.
	collectgarbage("setpause", 115)
	collectgarbage("setstepmul", 350)
	-- Deliberately NOT setting mainObject.continuousIntegrationMode: we want
	-- ModCache.lua to load normally for fast, accurate mod data, unlike the
	-- test harness which skips it to isolate mod-parsing changes.
	runCallback("OnInit")
	-- Replace eager UniqueDB/RareDB coroutine with exact on-demand lazy lookup
	-- BEFORE OnFrame runs so hundreds of unused uniques/rares are never parsed on boot.
	installLazyUniqueDB()
	runCallback("OnFrame") -- need at least one frame for everything to initialise
	if mainObject.promptMsg then
		error("PoB reported a startup problem: " .. tostring(mainObject.promptMsg), 0)
	end
end)

if not bootOk then
	writeFrame({ id = json.null, error = { message = "bridge init failed: " .. tostring(bootErr) } })
	os.exit(1)
end

-- Patch official PoE 2 skill stat mappings currently omitted from upstream PoB 2's
-- Data/SkillStatMap.lua so headless calculations match actual in-game behavior (never
-- overriding any stat once upstream PoB 2 adds it).
if data and data.skillStatMap then
	if data.skillStatMap["shield_wall_damage_+%_final_when_slammed"] == nil then
		-- Shield Wall (Data/Skills/act_str.lua): constantStats=100, qualityStats=2 per 1% Q
		-- ("100% more Damage if destroyed by your Skills", +2% more per 1% Gem Quality).
		-- Every Shield Wall rotation shatters its own walls via Warcries (Fortifying/Infernal
		-- Cry), Slams (Leap Slam/Sunder), or Shield Charge; PoB 2's CalcTools sums constant +
		-- quality into this stat (100 + 2*Q -> 2.0x at Q0, 2.4x at Q20).
		data.skillStatMap["shield_wall_damage_+%_final_when_slammed"] = {
			{ name = "Damage", type = "MORE", value = nil, flags = 0, keywordFlags = 0 },
		}
	end
end

-- Clear the boot-time ModCache parse table in-place (preserving the upvalue reference
-- held by modLib.parseMod) to reclaim ~8.6 MiB of RSS after PassiveTree finishes loading.
if modLib and type(modLib.parseModCache) == "table" then
	tableClear(modLib.parseModCache)
end

-- Reclaim transient boot garbage before any build loads, then keep incremental GC
-- brisk enough that steady-state compare bursts stay compact in RSS/HWM.
collectgarbage("collect")
collectgarbage("collect")
tryMallocTrim()
collectgarbage("setpause", 120)
collectgarbage("setstepmul", 250)

-- The build module; once a build is loaded, all the good stuff is in here.
local build = mainObject.main.modes["BUILD"]

-- Cached base skill snapshots, base ModDBs, revision metadata & gem lookup table
local cachedSkillBuild = nil
local cachedSkillBaseRev = nil
local cachedSkillWeaponSet = nil
local cachedSkillBases = nil
local cachedBaseBuild = nil
local cachedBaseRev = nil
local cachedBasePlayerDB = nil
local cachedBaseEnemyDB = nil
local cachedBaseMinionDB = nil
local cachedBaseDBChecked = false
local cachedProfileBuild = nil
local cachedProfileRev = nil
local cachedProfileMetrics = nil
local cachedMetaBuild = nil
local cachedMetaRev = nil
local cachedCanUseBonded = nil
local cachedWeaponKeystones = nil
local cachedFallbackJewelSlot = nil
local cachedFallbackJewelNode = nil
local cachedFallbackJewelChecked = false
local cachedBaseStatsFieldsKey = nil
local cachedBaseStatsResult = nil
local cachedTemplateEnvByWS = { }
local cachedMinionSnapsByWS = { }
local gemLookupByLower = nil

local function wipeCalcGlobalCache()
	if GlobalCache and GlobalCache.cachedData and GlobalCache.cachedData.CALCULATOR then
		if type(wipeTable) == "function" then
			wipeTable(GlobalCache.cachedData.CALCULATOR)
		else
			GlobalCache.cachedData.CALCULATOR = { }
		end
	end
end

local function invalidateSkillBaseCache()
	cachedSkillBuild = nil
	cachedSkillBaseRev = nil
	cachedSkillWeaponSet = nil
	cachedSkillBases = nil
	cachedBaseBuild = nil
	cachedBaseRev = nil
	cachedBasePlayerDB = nil
	cachedBaseEnemyDB = nil
	cachedBaseMinionDB = nil
	cachedBaseDBChecked = false
	B.cachedBaseMutableSnap = nil
	cachedProfileBuild = nil
	cachedProfileRev = nil
	cachedProfileMetrics = nil
	cachedMetaBuild = nil
	cachedMetaRev = nil
	cachedCanUseBonded = nil
	cachedWeaponKeystones = nil
	cachedFallbackJewelSlot = nil
	cachedFallbackJewelNode = nil
	cachedFallbackJewelChecked = false
	cachedBaseStatsFieldsKey = nil
	cachedBaseStatsResult = nil
	B.nodeModBuild = nil
	B.nodeModRev = nil
	B.nodeModWS = nil
	B.nodeModKS = nil
	B.nodeModList = nil
	tableClear(cachedTemplateEnvByWS)
	tableClear(cachedMinionSnapsByWS)
	tableClear(B.evalModRemovalTplByWS)
	B.evalModRemovalTplBuild = nil
	B.evalModRemovalTplRev = nil
	wipeCalcGlobalCache()
end

function B.stampSyntheticBaseFlags(baseStats, modDB)
	if type(baseStats) ~= "table" or not modDB or type(modDB.Flag) ~= "function" then
		return
	end
	if modDB:Flag(nil, "IgnoreAttributeRequirements") then
		baseStats.IgnoreAttributeRequirements = 1
	end
	if modDB:Flag(nil, "EnergyShieldProtectsMana") then
		baseStats.EnergyShieldProtectsMana = 1
	end
	local hasBloodMagic = modDB:Flag(nil, "BloodMagic")
		or modDB:Flag(nil, "CostLifeInsteadOfMana")
		or (type(modDB.Sum) == "function" and (tonumber(modDB:Sum("BASE", nil, "HybridManaAndLifeCost_Life")) or 0) >= 100)
	if hasBloodMagic then
		baseStats.BloodMagic = 1
	end
end

function B.resetBuildModeBeforeLoad()
	mainObject.promptMsg = nil
	B.trimParseModCache(true)
	local bmode = mainObject.main and mainObject.main.modes and mainObject.main.modes["BUILD"]
	if bmode then
		bmode.treeTab = nil
		bmode.skillsTab = nil
		bmode.itemsTab = nil
		bmode.calcsTab = nil
		bmode.configTab = nil
		bmode.importTab = nil
		bmode.notesTab = nil
		bmode.partyTab = nil
		bmode.compareTab = nil
		bmode.spec = nil
		bmode.xmlSectionList = nil
		bmode.savers = nil
		bmode.displayStats = nil
		bmode.minionDisplayStats = nil
		bmode.extraSaveStats = nil
		bmode.controls = { }
	end
end

function B.checkBuildLoadPromptError()
	if mainObject.promptMsg then
		local msg = tostring(mainObject.promptMsg)
		B.resetBuildModeBeforeLoad()
		error(msg, 0)
	end
end

local function ensureRevMetaCache()
	local rev = build and build.outputRevision or 0
	if cachedMetaBuild ~= build or cachedMetaRev ~= rev then
		cachedMetaBuild = build
		cachedMetaRev = rev
		cachedCanUseBonded = nil
		cachedWeaponKeystones = nil
		cachedFallbackJewelSlot = nil
		cachedFallbackJewelNode = nil
		cachedFallbackJewelChecked = false
		cachedBaseStatsFieldsKey = nil
		cachedBaseStatsResult = nil
	end
end

isBaseDBMutable = function(playerDB, enemyDB)
	-- CalcOffence/CalcPerform/CalcDefence call ReplaceMod/ReplaceModInternal or mutate tags
	-- in place, walking into modDB.parent. Only cache base DBs when none of those mutable keys
	-- exist on the base layer, guaranteeing strict read-only reuse across item swaps.
	if playerDB and playerDB.mods then
		if playerDB.mods["Multiplier:MomentumStacks"]
			or playerDB.mods["EnergyShieldRecoup"]
			or playerDB.mods["PhysicalEnergyShieldRecoup"]
			or playerDB.mods["LightningEnergyShieldRecoup"]
			or playerDB.mods["ColdEnergyShieldRecoup"]
			or playerDB.mods["FireEnergyShieldRecoup"]
			or playerDB.mods["ChaosEnergyShieldRecoup"]
			or playerDB.mods["CrossbowBoltCount"]
			or playerDB.mods["ReloadSpeed"]
			or playerDB.mods["SkillAttackTime"]
			or playerDB.mods["SpellDamageAppliesToAttacks"]
		then
			return true
		end
		for modName, _ in pairs(playerDB.mods) do
			if type(modName) == "string" and modName:match("Leech$") then
				return true
			end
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
	if cp then
		cachedBasePlayerDB = cp
		cachedBaseEnemyDB = ce
		cachedBaseMinionDB = cm
		B.cachedBaseMutableSnap = B.snapshotMutableBaseDB(cp, ce)
	else
		cachedBasePlayerDB = nil
		cachedBaseEnemyDB = nil
		cachedBaseMinionDB = nil
		B.cachedBaseMutableSnap = nil
	end
end

local function getBaseDBSpecEnv()
	local rev = build.outputRevision or 0
	if cachedBaseBuild == build and cachedBaseRev == rev and cachedBaseDBChecked and cachedBasePlayerDB then
		B.restoreMutableBaseDB(cachedBasePlayerDB, cachedBaseEnemyDB, B.cachedBaseMutableSnap)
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

local function optStr(v)
	if type(v) == "string" and v ~= "" then
		return v
	end
	return nil
end

local function isFiniteNumber(v)
	return type(v) == "number" and v == v and v ~= math.huge and v ~= -math.huge
end

local function finitePosOrZero(v)
	if type(v) ~= "number" or v ~= v or v == math.huge or v == -math.huge or v >= 1e14 or v <= 0 then
		return 0
	end
	return v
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

local RESIST_MAX_ELEM = {
	FireResistMax = "Fire",
	ColdResistMax = "Cold",
	LightningResistMax = "Lightning",
	ChaosResistMax = "Chaos",
}

local MINION_ADDITIVE_KEYS = {
	CombinedDPS = true,
	TotalDPS = true,
	WithIgniteDPS = true,
	TotalDotDPS = true,
	IgniteDPS = true,
	BleedDPS = true,
	PoisonDPS = true,
	AverageDamage = true,
}

local MINION_RATE_KEYS = {
	Speed = true,
	HitChance = true,
	CritChance = true,
	CritMultiplier = true,
	AreaOfEffectMod = true,
	ArmourBreakPerHit = true,
	HeavyStunBuildupAvg = true,
}

local PRIMARY_OFFENCE_KEYS = { "CombinedDPS", "TotalDPS", "WithIgniteDPS", "TotalDotDPS", "AverageDamage" }

local function primaryActorOffence(tbl)
	if type(tbl) ~= "table" then
		return 0
	end
	for _, k in ipairs(PRIMARY_OFFENCE_KEYS) do
		local v = finitePosOrZero(tbl[k])
		if v > 0 then
			return v
		end
	end
	return 0
end

local function hasPrimaryOffence(out)
	if type(out) ~= "table" then
		return false
	end
	if primaryActorOffence(out) > 0 then
		return true
	end
	if type(out.Minion) == "table" and primaryActorOffence(out.Minion) > 0 then
		return true
	end
	return false
end

local function isMinionDominant(out)
	if type(out) ~= "table" or type(out.Minion) ~= "table" then
		return false
	end
	return primaryActorOffence(out.Minion) > primaryActorOffence(out)
end

local function getActiveWeaponSet()
	return (build and build.calcsTab and build.calcsTab.mainEnv and build.calcsTab.mainEnv.weaponSet)
		or (build and build.itemsTab and build.itemsTab.activeItemSet and build.itemsTab.activeItemSet.weaponSet)
		or 1
end

local function isSlotActiveForWeaponSet(slot, activeWeaponSet)
	if not slot then
		return false
	end
	if slot.nodeId ~= nil then
		return (build and build.spec and build.spec.allocNodes and build.spec.allocNodes[slot.nodeId] ~= nil) and true or false
	end
	if slot.weaponSet ~= nil then
		if slot.inactive then
			return false
		end
		return slot.weaponSet == activeWeaponSet
	end
	return (not slot.IsShown) or slot:IsShown()
end

local function normalizeReqSlotName(sname)
	if type(sname) ~= "string" then
		return ""
	end
	if type(baseWeaponSlotName) == "function" then
		return baseWeaponSlotName(sname)
	end
	return (sname:gsub(" Swap$", ""):gsub(" Set %d+$", ""))
end

local function synthResistMax(out, elem)
	if not out then return nil end
	local existing = out[elem .. "ResistMax"]
	if isFiniteNumber(existing) then
		return existing
	end
	local res = out[elem .. "Resist"]
	local missing = out["Missing" .. elem .. "Resist"]
	if isFiniteNumber(res) and isFiniteNumber(missing) then
		if elem == "Chaos" and (res >= 100 or out.ChaosInoculation) then
			return nil
		end
		return res + missing
	end
	return nil
end

local function resolveOutputStat(out, key, preferMinion)
	if type(out) ~= "table" then
		return nil
	end
	local elem = RESIST_MAX_ELEM[key]
	if elem then
		return synthResistMax(out, elem)
	end
	local val = out[key]
	local minion = type(out.Minion) == "table" and out.Minion or nil
	if not minion then
		return val
	end
	-- Mirror PoB 2 Modules/Data.lua:205-217: sum player + minion for additive damage/DPS stats
	-- while keeping FullDPS non-additive (calcFullDPS already aggregates both actors).
	if MINION_ADDITIVE_KEYS[key] then
		local mval = minion[key]
		if val == nil and mval == nil then
			return nil
		end
		return finitePosOrZero(val) + finitePosOrZero(mval)
	end
	if key == "FullDPS" then
		if finitePosOrZero(val) > 0 then
			return val
		end
		if minion.FullDPS ~= nil then
			return minion.FullDPS
		end
		return val
	end
	if MINION_RATE_KEYS[key] then
		local useMinion = preferMinion
		if useMinion == nil then
			useMinion = isMinionDominant(out)
		end
		if useMinion and minion[key] ~= nil then
			return minion[key]
		end
		return val
	end
	return val
end

local function extractStatsForFields(out, fields, lockedPreferMinion)
	local res = { }
	if type(out) ~= "table" then return res end
	local hasMinion = type(out.Minion) == "table"
	local preferMinion = lockedPreferMinion
	if preferMinion == nil then
		preferMinion = isMinionDominant(out)
	end
	if type(fields) == "table" and fields ~= json.null and #fields > 0 then
		for _, k in ipairs(fields) do
			res[k] = cleanStatValue(resolveOutputStat(out, k, preferMinion))
		end
	else
		for k, v in pairs(out) do
			if type(k) == "string" and isScalar(v) then
				res[k] = cleanStatValue(v)
			end
		end
		if hasMinion then
			for k, _ in pairs(MINION_ADDITIVE_KEYS) do
				local mv = resolveOutputStat(out, k, preferMinion)
				if isScalar(mv) then
					res[k] = cleanStatValue(mv)
				end
			end
			if preferMinion then
				for k, _ in pairs(MINION_RATE_KEYS) do
					local mv = resolveOutputStat(out, k, true)
					if isScalar(mv) then
						res[k] = cleanStatValue(mv)
					end
				end
			end
			if finitePosOrZero(out.FullDPS) == 0 and isScalar(out.Minion.FullDPS) then
				res.FullDPS = cleanStatValue(out.Minion.FullDPS)
			end
		end
		for maxKey, elem in pairs(RESIST_MAX_ELEM) do
			if res[maxKey] == nil then
				local synth = synthResistMax(out, elem)
				if synth ~= nil then
					res[maxKey] = cleanStatValue(synth)
				end
			end
		end
	end
	return res
end

-- ===========================================================================
-- RPC methods
-- ===========================================================================

local methods = { }

methods.list_gems = function(params)
	params = params or { }
	local q = optStr(params.query)
	local query = q and q:lower() or nil
	local onlySupports = (params.onlySupports ~= nil and params.onlySupports ~= json.null) and params.onlySupports or nil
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
	B.resetBuildModeBeforeLoad()
	mainObject.main:SetMode("BUILD", false, optStr(params and params.name) or "New Build")
	runCallback("OnFrame")
	B.checkBuildLoadPromptError()
	build = mainObject.main.modes["BUILD"]
	ensureBuildLoaded()
	B.stripPostLoadUiControls(build)
	return { ok = true }
end

methods.load_build_xml = function(params)
	local xml = optStr(params and params.xml)
	if not xml then
		error("params.xml is required", 0)
	end
	invalidateSkillBaseCache()
	B.resetBuildModeBeforeLoad()
	-- Reclaim the outgoing BuildMode (~20 MiB) BEFORE allocating the incoming BuildMode so
	-- LuaJIT's lj_alloc does not mmap a second 20+ MiB arena slab on build reloads/syncs.
	collectgarbage("collect")
	collectgarbage("collect")
	tryMallocTrim()
	collectgarbage("setpause", 110)
	collectgarbage("setstepmul", 400)
	local loadedTempMods = nil
	if B.xmlHasCraftedItems(xml) then
		loadedTempMods = B.loadItemModsIfNeeded(B.AFFIX_POOL_MOD_KEYS)
	end
	mainObject.main:SetMode("BUILD", false, optStr(params and params.name) or "", xml)
	local okFrame, frameErr = pcall(runCallback, "OnFrame")
	if not okFrame then
		if loadedTempMods then
			B.releaseTempItemMods(loadedTempMods, true)
		end
		B.resetBuildModeBeforeLoad()
		collectgarbage("setpause", 120)
		collectgarbage("setstepmul", 250)
		error(frameErr, 0)
	end
	if mainObject.promptMsg then
		local msg = tostring(mainObject.promptMsg)
		if loadedTempMods then
			B.releaseTempItemMods(loadedTempMods, true)
		end
		B.resetBuildModeBeforeLoad()
		collectgarbage("setpause", 120)
		collectgarbage("setstepmul", 250)
		error(msg, 0)
	end
	build = mainObject.main.modes["BUILD"]
	local okLoaded, loadedErr = pcall(ensureBuildLoaded)
	if not okLoaded then
		if loadedTempMods then
			B.releaseTempItemMods(loadedTempMods, true)
		end
		B.resetBuildModeBeforeLoad()
		collectgarbage("setpause", 120)
		collectgarbage("setstepmul", 250)
		error(loadedErr, 0)
	end
	if loadedTempMods then
		B.releaseTempItemMods(loadedTempMods, true)
	end
	B.stripPostLoadUiControls(build)
	B.trimParseModCache(false)
	collectgarbage("collect")
	tryMallocTrim()
	collectgarbage("setpause", 120)
	collectgarbage("setstepmul", 250)
	return { ok = true }
end

methods.load_build_code = function(params)
	local rawCode = optStr(params and params.code)
	if not rawCode then
		error("params.code is required", 0)
	end
	local code = rawCode:gsub("%s+", ""):gsub("-", "+"):gsub("_", "/")
	local ok, decoded = pcall(common.base64.decode, code)
	if not ok or not decoded then
		error("failed to base64-decode build code: " .. tostring(decoded), 0)
	end
	local xmlText, inflateErr = Inflate(decoded)
	if not xmlText or xmlText == "" then
		error("failed to decode build code: " .. tostring(inflateErr or "zlib inflate produced no output"), 0)
	end
	return methods.load_build_xml({ xml = xmlText, name = optStr(params and params.name) })
end

methods.save_build_xml = function()
	ensureBuildLoaded()
	ensureCalcsOutputForSave()
	return { xml = B.saveBuildDB("code") }
end

methods.save_build_code = function()
	ensureBuildLoaded()
	ensureCalcsOutputForSave()
	local xmlText = B.saveBuildDB("code")
	local deflated, defErr = Deflate(xmlText)
	if not deflated or deflated == "" then
		error("zlib deflate failed: " .. tostring(defErr or "cannot produce share code; use save_build_xml instead"), 0)
	end
	local code = common.base64.encode(deflated):gsub("+", "-"):gsub("/", "_")
	return { code = code }
end

methods.get_stats = function(params)
	ensureBuildLoaded()
	local output = build.calcsTab.mainOutput
	local fields = (params and type(params.fields) == "table" and params.fields ~= json.null) and params.fields or nil
	return { stats = extractStatsForFields(output, fields) }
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
	local q = optStr(params.query)
	local query = q and q:lower() or nil
	local wantType = optStr(params.type)
	local ascendFilter = (params.ascendancyName ~= nil and params.ascendancyName ~= json.null) and params.ascendancyName or nil -- nil = no filter; false/"" = main tree only; a name = just that ascendancy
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
	local snapshot = B.saveBuildDB("select_class_snapshot")
	local ok, err = pcall(function()
		if params.classId ~= nil and params.classId ~= json.null then
			build.spec:SelectClass(tonumber(params.classId))
		end
		if params.ascendClassId ~= nil and params.ascendClassId ~= json.null then
			build.spec:SelectAscendClass(tonumber(params.ascendClassId))
		end
		if params.secondaryAscendClassId ~= nil and params.secondaryAscendClassId ~= json.null then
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
	newSpec.title = optStr(params and params.title) or "New Tree"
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
	build.treeTab:CopyTree(sourceIndex, optStr(params and params.title))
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
	local title = optStr(params and params.title)
	if not title then error("params.title is required", 0) end
	spec.title = title
	return { ok = true }
end

methods.delete_spec = function(params)
	ensureBuildLoaded()
	local index = tonumber(params and params.index)
	if not index then error("params.index is required", 0) end
	if not build.treeTab.specList[index] then error("unknown spec index " .. tostring(params.index), 0) end
	if #build.treeTab.specList <= 1 then error("cannot delete the only remaining tree spec", 0) end
	local prevActive = build.treeTab.activeSpec or 1
	table.remove(build.treeTab.specList, index)
	if index < prevActive then
		build.treeTab:SetActiveSpec(math.max(1, prevActive - 1))
	elseif index == prevActive or build.treeTab.activeSpec > #build.treeTab.specList then
		build.treeTab:SetActiveSpec(math.max(1, math.min(index - 1, #build.treeTab.specList)))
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
	local newSet = build.itemsTab:NewItemSet(nil, optStr(params and params.title) or "New Set")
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
	local newSet = build.itemsTab:CopyItemSet(sourceId, optStr(params and params.title))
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
	local title = optStr(params and params.title)
	if not title then error("params.title is required", 0) end
	build.itemsTab:RenameItemSet(id, title)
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
	local text = optStr(params and params.text)
	if not text then error("params.text (raw item text) is required", 0) end
	local loadedTempMods = nil
	if text:find("Crafted:%s*true") or text:find("{ ", 1, true) then
		loadedTempMods = B.loadItemModsIfNeeded(B.AFFIX_POOL_MOD_KEYS)
	end
	local okItem, itemOrErr = pcall(function()
		return new("Item"):Item(text)
	end)
	if loadedTempMods then
		B.releaseTempItemMods(loadedTempMods)
	end
	if not okItem then
		error(itemOrErr, 0)
	end
	local item = itemOrErr
	if not item.base then
		error("could not parse item text (unrecognised base type or format)", 0)
	end
	local slotName = optStr(params and params.slot)
	if slotName then
		if not build.itemsTab.slots[slotName] then
			error("unknown slot: " .. tostring(slotName), 0)
		end
	else
		local activeWeaponSet = getActiveWeaponSet()
		for _, slot in ipairs(build.itemsTab.orderedSlots) do
			local shown = isSlotActiveForWeaponSet(slot, activeWeaponSet)
			if shown and build.itemsTab:IsItemValidForSlot(item, slot.slotName) then
				slotName = slot.slotName
				break
			end
		end
	end
	if not slotName or not build.itemsTab.slots[slotName] then
		error("no compatible slot found for this item; pass params.slot explicitly", 0)
	end
	build.itemsTab:AddItem(item, true)
	build.itemsTab.slots[slotName]:SetSelItemId(item.id)
	build.itemsTab:PopulateSlots()
	invalidateSkillBaseCache()
	refreshBuild()
	return { ok = true, itemId = item.id, slot = slotName, itemName = item.name }
end

methods.unequip_item = function(params)
	ensureBuildLoaded()
	local slotName = optStr(params and params.slot)
	if not slotName then error("params.slot is required", 0) end
	local slot = build.itemsTab.slots[slotName]
	if not slot then error("unknown slot " .. tostring(slotName), 0) end
	slot:SetSelItemId(0)
	build.itemsTab:PopulateSlots()
	invalidateSkillBaseCache()
	refreshBuild()
	return { ok = true }
end

methods.select_slot_item = function(params)
	ensureBuildLoaded()
	local slotName = optStr(params and params.slot)
	if not slotName then error("params.slot is required", 0) end
	local slot = build.itemsTab.slots[slotName]
	if not slot then error("unknown slot " .. tostring(slotName), 0) end
	slot:SetSelItemId(tonumber(params.itemId) or 0)
	build.itemsTab:PopulateSlots()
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

local function resolveDpsKey(out, key, preferMinion)
	if type(out) ~= "table" or not key then
		return 0
	end
	if key == "FullDPS" then
		if preferMinion == true then
			if type(out.Minion) == "table" and out.Minion.FullDPS ~= nil then
				return finitePosOrZero(out.Minion.FullDPS)
			end
			return 0
		elseif preferMinion == false then
			return finitePosOrZero(out.FullDPS)
		end
	end
	return finitePosOrZero(resolveOutputStat(out, key, preferMinion))
end

local function pickPrimaryDps(out, lockedKey, lockedPreferMinion)
	if type(out) ~= "table" then
		return 0, lockedKey, lockedPreferMinion
	end
	if lockedKey then
		local prefer = lockedPreferMinion
		if prefer == nil then
			prefer = isMinionDominant(out)
		end
		return resolveDpsKey(out, lockedKey, prefer), lockedKey, prefer
	end
	local prefer = isMinionDominant(out)
	for _, k in ipairs(PRIMARY_OFFENCE_KEYS) do
		local v = resolveDpsKey(out, k, prefer)
		if v > 0 then
			return v, k, prefer
		end
	end
	return 0, nil, prefer
end

local function extractSkillMetrics(out, lockedKey, lockedPreferMinion)
	if type(out) ~= "table" then
		return {
			dps = 0, dpsKey = lockedKey, dpsUseMinion = lockedPreferMinion,
			avg = 0, ign = 0, bld = 0, psn = 0, dot = 0,
			spd = 0, hit = 0, crit = 0, critMul = 0, manaCost = 0, aoe = 1,
		}
	end
	local dps, chosenKey, preferMinion = pickPrimaryDps(out, lockedKey, lockedPreferMinion)
	return {
		dps = dps,
		dpsKey = chosenKey,
		dpsUseMinion = preferMinion,
		avg = finitePosOrZero(resolveOutputStat(out, "AverageDamage", preferMinion)),
		ign = finitePosOrZero(resolveOutputStat(out, "IgniteDPS", preferMinion)),
		bld = finitePosOrZero(resolveOutputStat(out, "BleedDPS", preferMinion)),
		psn = finitePosOrZero(resolveOutputStat(out, "PoisonDPS", preferMinion)),
		dot = finitePosOrZero(resolveOutputStat(out, "TotalDotDPS", preferMinion)),
		spd = tonumber(resolveOutputStat(out, "Speed", preferMinion)) or 0,
		hit = tonumber(resolveOutputStat(out, "HitChance", preferMinion)) or 0,
		crit = tonumber(resolveOutputStat(out, "CritChance", preferMinion)) or 0,
		critMul = tonumber(resolveOutputStat(out, "CritMultiplier", preferMinion)) or 0,
		manaCost = tonumber(out.ManaCost) or 0,
		aoe = tonumber(resolveOutputStat(out, "AreaOfEffectMod", preferMinion)) or 1,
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
		if activeSkill.socketGroup == group and (not activeSkill.actor or activeSkill.actor == env.player) then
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

local function modDBHasModKey(db, key)
	while db do
		if db.mods and db.mods[key] and #db.mods[key] > 0 then
			return true
		end
		db = db.parent
	end
	return false
end

local function envHasSocketOrGroupMods(env)
	if not env then
		return false
	end
	return modDBHasModKey(env.modDB, "SocketProperty")
		or modDBHasModKey(env.modDB, "GroupProperty")
		or modDBHasModKey(env.itemModDB, "SocketProperty")
		or modDBHasModKey(env.itemModDB, "GroupProperty")
end

local function envCannotGainSpiritFromEquipment(env)
	if not env then
		return false
	end
	if env.modDB and env.modDB:Flag(nil, "CannotGainSpiritFromEquipment") then
		return true
	end
	if env.allocNodes then
		for _, node in pairs(env.allocNodes) do
			if node and node.type == "Keystone" and node.modList and node.modList:Flag(nil, "CannotGainSpiritFromEquipment") then
				return true
			end
		end
	end
	local ksMap = env.spec and env.spec.tree and env.spec.tree.keystoneMap
	if ksMap and env.modDB then
		for _, ksName in ipairs(env.modDB:List(nil, "Keystone")) do
			local ksNode = ksMap[ksName]
			if ksNode and ksNode.modList and ksNode.modList:Flag(nil, "CannotGainSpiritFromEquipment") then
				return true
			end
		end
	end
	return false
end

local function envHasHollowPalm(env)
	if not env or not env.player or not env.player.itemList then
		return false
	end
	if env.player.itemList["Weapon 1"] or env.player.itemList["Weapon 2"] then
		return false
	end
	if env.player.modDB and env.player.modDB.conditions and env.player.modDB.conditions["HollowPalm"] then
		return true
	end
	if env.modDB then
		for _, ksName in ipairs(env.modDB:List(nil, "Keystone")) do
			if ksName == "Hollow Palm Technique" then
				return true
			end
		end
	end
	return false
end

local function restoreEnvItemMods(env, preCannotGainSpirit, preHollowPalm)
	-- CalcSetup.lua adds item.charmLimit and item.spiritValue directly to env.modDB
	-- (not env.itemModDB) inside `if not accelerate.requirementsItems then`, and sets
	-- `HollowPalm` inside `if not accelerate.skills then`, so wipeEnv clears them on
	-- accelerated secondary-skill passes. Re-apply from env.player.itemList and keystones
	-- so Sceptre Spirit, Belt Charm Slots, and Hollow Palm stay exact across every skill.
	if not env or not env.modDB or not env.player or not env.player.itemList then
		return
	end
	local noEquipSpirit = preCannotGainSpirit or envCannotGainSpiritFromEquipment(env)
	for _, item in pairs(env.player.itemList) do
		if item then
			if item.charmLimit then
				env.modDB:NewMod("CharmLimit", "BASE", item.charmLimit, item.modSource)
			end
			if item.spiritValue and not noEquipSpirit then
				env.modDB:NewMod("Spirit", "BASE", item.spiritValue, item.modSource)
			end
		end
	end
	if preHollowPalm or envHasHollowPalm(env) then
		env.player.modDB.conditions["HollowPalm"] = true
	end
end

local function captureSharedEnvAccelMeta(sharedEnv)
	if not sharedEnv or sharedEnv._bridgeAccelCaptured then
		return
	end
	sharedEnv._bridgeAccelCaptured = true
	sharedEnv._bridgeHasSocketOrGroupMods = envHasSocketOrGroupMods(sharedEnv)
	sharedEnv._bridgeCannotGainSpirit = envCannotGainSpiritFromEquipment(sharedEnv)
	sharedEnv._bridgeHollowPalm = envHasHollowPalm(sharedEnv)
	if sharedEnv.override and type(sharedEnv.override.conditions) == "table" and #sharedEnv.override.conditions > 0 then
		local conds = { }
		for i, flag in ipairs(sharedEnv.override.conditions) do
			conds[i] = flag
		end
		sharedEnv._bridgeOverrideConditions = conds
	end
	if sharedEnv.override and sharedEnv.override.extraJewelFuncs then
		sharedEnv._bridgeExtraJewelFuncs = sharedEnv.override.extraJewelFuncs
	end
end

local MAIN_SKILL_COUPLED_CONDS = {
	"AttackedRecently",
	"CastSpellRecently",
	"HitRecently",
	"HitSpellRecently",
	"UsedMovementSkillRecently",
	"UsedMinionSkillRecently",
	"UsedVaalSkillRecently",
	"Channelling",
	"HaveTotem",
	"SummonedTotemRecently",
	"TotemsHitRecently",
	"TotemsSpellHitRecently",
	"DetonatedMinesRecently",
	"TriggeredTrapsRecently",
}

local MAIN_SKILL_COUPLED_COND_SET = { }
for _, c in ipairs(MAIN_SKILL_COUPLED_CONDS) do
	MAIN_SKILL_COUPLED_COND_SET[c] = true
end

local function isShapeshiftSkill(skill)
	local st = skill and skill.skillTypes
	if not st then
		return false
	end
	return ((SkillType.Bear and st[SkillType.Bear])
		or (SkillType.Wolf and st[SkillType.Wolf])
		or (SkillType.Wyvern and st[SkillType.Wyvern])) and true or false
end

local itemUsesAnyCondition

local function canSkipPlayerDefenceInSecondary(sharedEnv, activeSkill, repItem)
	if not sharedEnv or not sharedEnv._bridgePreOffOut or not sharedEnv._bridgeDefSkipSafe then
		return false
	end
	if isShapeshiftSkill(sharedEnv._bridgeOrigMainSkill) or isShapeshiftSkill(activeSkill) then
		return false
	end
	local mainEnv = build and build.calcsTab and build.calcsTab.mainEnv
	local condsUsed = mainEnv and mainEnv.conditionsUsed
	if condsUsed then
		for _, c in ipairs(MAIN_SKILL_COUPLED_CONDS) do
			if condsUsed[c] ~= nil then
				return false
			end
		end
	end
	if repItem and itemUsesAnyCondition(repItem, MAIN_SKILL_COUPLED_COND_SET) then
		return false
	end
	return true
end

local function isPureMinionSkill(activeSkill)
	if not activeSkill or not activeSkill.minion then
		return false
	end
	local sf = activeSkill.activeEffect and activeSkill.activeEffect.statSet and activeSkill.activeEffect.statSet.skillFlags
	if not sf or not sf.minion or sf.hit or sf.attack or sf.spell or sf.dot or sf.totem or sf.trap or sf.mine then
		return false
	end
	return true
end

local function runSecondarySkillCalc(calcs, calcFunc, sharedEnv, cachedPlayerDB, cachedEnemyDB, cachedMinionDB, baseOverride, skIdx, group, captureMinionSlot, skipPureMinionPlayerOff)
	local forcedWeaponSet = nil
	if baseOverride and baseOverride.weaponSet and (not group or group["set" .. baseOverride.weaponSet] ~= false) then
		forcedWeaponSet = baseOverride.weaponSet
	end
	local skOverride = {
		repSlotName = baseOverride and baseOverride.repSlotName or nil,
		repItem = baseOverride and baseOverride.repItem or nil,
		addNodes = baseOverride and baseOverride.addNodes or nil,
		toggleFlask = baseOverride and baseOverride.toggleFlask or nil,
		toggleCharm = baseOverride and baseOverride.toggleCharm or nil,
		mainSocketGroup = skIdx,
		weaponSet = forcedWeaponSet,
	}
	if sharedEnv and group and calcs then
		captureSharedEnvAccelMeta(sharedEnv)
		local groupSet = forcedWeaponSet or (build.skillsTab and build.skillsTab.GetSocketGroupWeaponSet and build.skillsTab:GetSocketGroupWeaponSet(group)) or sharedEnv.weaponSet
		-- Bypass SKILL_ACCEL when SocketProperty/GroupProperty mods exist or when simulating
		-- temporary passive nodes (addNodes), because CalcSetup.lua skips nodeAlloc/item setup
		-- under SKILL_ACCEL.
		if groupSet == sharedEnv.weaponSet and not sharedEnv._bridgeHasSocketOrGroupMods and not (baseOverride and baseOverride.addNodes) then
			local activeSkill = findActiveSkillForGroup(sharedEnv, group)
			if activeSkill then
				skOverride.weaponSet = groupSet
				if sharedEnv._bridgeExtraJewelFuncs then
					skOverride.extraJewelFuncs = sharedEnv._bridgeExtraJewelFuncs
				end
				if sharedEnv._bridgeOverrideConditions then
					local conds = { }
					for i, flag in ipairs(sharedEnv._bridgeOverrideConditions) do
						conds[i] = flag
					end
					skOverride.conditions = conds
				end
				local preGemsLen = sharedEnv.requirementsTableGems and #sharedEnv.requirementsTableGems or nil
				local skipPlayerDef = canSkipPlayerDefenceInSecondary(sharedEnv, activeSkill, baseOverride and baseOverride.repItem)
				local wantMinionSnap = (captureMinionSlot ~= nil) and isPureMinionSkill(activeSkill)
				local skipPlayerOff = (skipPureMinionPlayerOff == true) and isPureMinionSkill(activeSkill)
				local ok, out = pcall(function()
					B.restoreMutableBaseDB(cachedPlayerDB, cachedEnemyDB, B.cachedBaseMutableSnap)
					local nextEnv = calcs.initEnv(build, "CALCULATOR", skOverride, {
						cachedPlayerDB = cachedPlayerDB,
						cachedEnemyDB = cachedEnemyDB,
						cachedMinionDB = cachedMinionDB,
						env = sharedEnv,
						accelerate = SKILL_ACCEL,
					})
					nextEnv.override = skOverride
					restoreEnvItemMods(nextEnv, sharedEnv._bridgeCannotGainSpirit, sharedEnv._bridgeHollowPalm)
					nextEnv.player.mainSkill = activeSkill
					nextEnv.triggerSourceCache = { }
					if skipPlayerDef then
						B.skipPlayerDefEnv = nextEnv
						B.skipPlayerDefOut = sharedEnv._bridgePreOffOut
						B.skipPlayerDefConds = sharedEnv._bridgePreOffDefConds
					end
					if skipPlayerOff then
						B.skipPlayerOffEnv = nextEnv
					end
					if wantMinionSnap then
						B.captureMinionEnv = nextEnv
						B.captureMinionSkill = activeSkill
						B.capturedMinionSnap = nil
					end
					calcs.perform(nextEnv, true)
					return nextEnv.player.output
				end)
				local capturedSnap = wantMinionSnap and B.capturedMinionSnap or nil
				B.skipPlayerDefEnv = nil
				B.skipPlayerDefOut = nil
				B.skipPlayerDefConds = nil
				B.skipPlayerOffEnv = nil
				B.captureMinionEnv = nil
				B.captureMinionSkill = nil
				B.capturedMinionSnap = nil
				-- CalcSetup.lua unconditionally t_inserts a "Support Gems" row into
				-- env.requirementsTableGems on every initEnv; restore pre-secondary length
				-- so rows never accumulate across secondary passes.
				if preGemsLen and sharedEnv.requirementsTableGems then
					for i = #sharedEnv.requirementsTableGems, preGemsLen + 1, -1 do
						sharedEnv.requirementsTableGems[i] = nil
					end
				end
				if ok and out then
					if capturedSnap and captureMinionSlot then
						captureMinionSlot[skIdx] = capturedSnap
					end
					return out
				end
				skOverride.weaponSet = forcedWeaponSet
				skOverride.extraJewelFuncs = nil
				skOverride.conditions = nil
			end
		end
	end
	local ok, out = pcall(calcFunc, skOverride, false, nil, true)
	if ok and out then
		return out
	end
	return nil
end

local function computeSkillSnapshots(calcFunc, outputBase, baseOverride, baseEnv, cachedPlayerDB, cachedEnemyDB, cachedMinionDB)
	local list = { }
	local mainIdx = build.mainSocketGroup or 1
	local groups = (build.skillsTab and build.skillsTab.socketGroupList) or { }
	local calcs = build.calcsTab and build.calcsTab.calcs
	local ov = baseOverride or { }
	local ws = ov.weaponSet or getActiveWeaponSet()
	local minionSnapSlot = nil
	if ov.repItem == nil and ov.addNodes == nil and ov.toggleFlask == nil and ov.toggleCharm == nil then
		minionSnapSlot = { }
		cachedMinionSnapsByWS[ws] = minionSnapSlot
	end
	-- Extract main skill metrics BEFORE baseEnv can be reused/mutated by secondary passes.
	local mainOutMetrics = outputBase and extractSkillMetrics(outputBase) or nil
	for idx, group in ipairs(groups) do
		if group.enabled ~= false and group.gemList and #group.gemList > 0 then
			local label = getSkillGroupLabel(group)
			if label ~= "Thorns" or idx == mainIdx then
				local m
				if idx == mainIdx and mainOutMetrics then
					m = mainOutMetrics
				else
					if not baseEnv and calcs then
						local specEnv = getBaseDBSpecEnv()
						local okInit, e, cp, ce, cm = pcall(calcs.initEnv, build, "CALCULATOR", ov, specEnv)
						if okInit and e then
							baseEnv, cachedPlayerDB, cachedEnemyDB, cachedMinionDB = e, cp, ce, cm
							if not specEnv then
								storeBaseDBCache(cp, ce, cm)
							end
						end
					end
					local out = runSecondarySkillCalc(calcs, calcFunc, baseEnv, cachedPlayerDB, cachedEnemyDB, cachedMinionDB, ov, idx, group, minionSnapSlot, false)
					if out then
						m = extractSkillMetrics(out)
					end
				end
				if m and (m.dps > 0 or m.avg > 0 or idx == mainIdx) then
					list[#list + 1] = {
						index = idx,
						name = label,
						isMain = (idx == mainIdx),
						includeInFullDPS = (group.includeInFullDPS == true),
						dpsKey = m.dpsKey,
						dpsUseMinion = m.dpsUseMinion,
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
	table.sort(list, function(a, b)
		if a.isMain ~= b.isMain then return a.isMain end
		if a.includeInFullDPS ~= b.includeInFullDPS then return a.includeInFullDPS end
		if a.baseDps ~= b.baseDps then return a.baseDps > b.baseDps end
		return a.index < b.index
	end)
	while #list > 10 do
		list[#list] = nil
	end
	return list
end

local function getBaseSkillSnapshots(calcFunc, outputBase, activeWeaponSet)
	local rev = build.outputRevision or 0
	local ws = activeWeaponSet or getActiveWeaponSet()
	if cachedSkillBuild == build and cachedSkillBaseRev == rev and cachedSkillWeaponSet == ws and cachedSkillBases then
		return cachedSkillBases
	end
	local list = computeSkillSnapshots(calcFunc, outputBase, { weaponSet = ws })
	cachedSkillBuild = build
	cachedSkillBaseRev = rev
	cachedSkillWeaponSet = ws
	cachedSkillBases = list
	return list
end

function B.computeOverrideBaselineOutput(calcs, calcFunc, baseOv, usedFullDPS)
	local wsEnv, cp, ce, cm
	local wsOut = nil
	if calcs then
		local specEnv = getBaseDBSpecEnv()
		local okInit, e, c1, c2, c3 = pcall(calcs.initEnv, build, "CALCULATOR", baseOv, specEnv)
		if okInit and e then
			wsEnv, cp, ce, cm = e, c1, c2, c3
			if not specEnv then
				storeBaseDBCache(cp, ce, cm)
			end
			wsEnv.triggerSourceCache = { }
			local okPerf = pcall(calcs.perform, wsEnv)
			if okPerf and wsEnv.player and wsEnv.player.output then
				wsOut = wsEnv.player.output
				if usedFullDPS then
					B.restoreMutableBaseDB(cp, ce, B.cachedBaseMutableSnap)
					local okFull, fullDPS = pcall(calcs.calcFullDPS, build, "CALCULATOR", baseOv, {
						cachedPlayerDB = cp,
						cachedEnemyDB = ce,
						cachedMinionDB = cm,
						env = nil,
						triggerSourceCache = wsEnv.triggerSourceCache,
					})
					if okFull and fullDPS then
						wsOut.SkillDPS = fullDPS.skills
						wsOut.FullDPS = fullDPS.combinedDPS
						wsOut.FullDotDPS = fullDPS.TotalDotDPS
					else
						wsOut = nil
						wsEnv = nil
					end
				end
			else
				wsEnv = nil
			end
		end
	end
	if not wsOut and calcFunc then
		local okCalc, out = pcall(calcFunc, baseOv, true)
		if okCalc and out then
			wsOut = out
		end
	end
	return wsOut, wsEnv, cp, ce, cm
end

local function computeWeaponSetOutput(calcs, calcFunc, ws, usedFullDPS)
	return B.computeOverrideBaselineOutput(calcs, calcFunc, { weaponSet = ws }, usedFullDPS)
end

local function findMainBaseSkill(skills)
	if type(skills) ~= "table" then
		return nil
	end
	for _, sk in ipairs(skills) do
		if sk.isMain then
			return sk
		end
	end
	return nil
end

local function makeWeaponSetBaselineGetter(activeWeaponSet, calcFunc, calcs, outputBase, baseStats, baseSkills, fields, usedFullDPS)
	local defaultBaseline = {
		weaponSet = activeWeaponSet,
		output = outputBase,
		stats = baseStats,
		skills = baseSkills,
		mainBase = findMainBaseSkill(baseSkills),
		preferMinion = isMinionDominant(outputBase),
		hasPrimaryOffence = hasPrimaryOffence(outputBase),
		isDefault = true,
	}
	local cache = { }
	return function(ws)
		if ws == nil or ws == activeWeaponSet then
			return defaultBaseline
		end
		if cache[ws] then
			return cache[ws]
		end
		local wsOut, wsEnv, cp, ce, cm = computeWeaponSetOutput(calcs, calcFunc, ws, usedFullDPS)
		if not wsOut then
			return defaultBaseline
		end
		local wsPreferMinion = isMinionDominant(wsOut)
		local wsHasOffence = hasPrimaryOffence(wsOut)
		local wsStats = extractStatsForFields(wsOut, fields, wsPreferMinion)
		B.stampSyntheticBaseFlags(wsStats, wsEnv and wsEnv.player and wsEnv.player.modDB)
		local wsSkills = computeSkillSnapshots(calcFunc, wsOut, { weaponSet = ws }, wsEnv, cp, ce, cm)
		local entry = {
			weaponSet = ws,
			output = wsOut,
			stats = wsStats,
			skills = wsSkills,
			mainBase = findMainBaseSkill(wsSkills),
			preferMinion = wsPreferMinion,
			hasPrimaryOffence = wsHasOffence,
			isDefault = false,
		}
		cache[ws] = entry
		return entry
	end
end

local function buildCanUseBonded()
	ensureRevMetaCache()
	if cachedCanUseBonded ~= nil then
		return cachedCanUseBonded
	end
	local mainEnv = build and build.calcsTab and build.calcsTab.mainEnv
	local res = false
	if mainEnv and mainEnv.modDB and mainEnv.modDB:Flag(nil, "CanUseBonded") then
		res = true
	elseif mainEnv and mainEnv.allocNodes then
		for _, node in pairs(mainEnv.allocNodes) do
			if node and node.modList and node.modList:Flag(nil, "CanUseBonded") then
				res = true
				break
			end
		end
	end
	cachedCanUseBonded = res
	return res
end

local function countNonJewelSockets(item)
	local count = 0
	local sawJewel = false
	if type(item.sockets) == "table" then
		for _, s in pairs(item.sockets) do
			if type(s) == "table" then
				local st = type(s.type) == "string" and s.type:lower() or nil
				local sc = type(s.color) == "string" and s.color:upper() or nil
				if st == "jewel" or sc == "J" or s.group == "J" then
					sawJewel = true
				else
					count = count + 1
				end
			end
		end
	end
	if sawJewel then
		return count
	end
	return math.max(count, tonumber(item.itemSocketCount) or 0)
end

local ITEM_SUMMARY_KIND_MAP = {
	{ "implicitModLines", "implicit" },
	{ "enchantModLines", "enchant" },
	{ "runeModLines", "rune" },
	{ "explicitModLines", "explicit" },
}

local DEFAULT_COMPARE_FIELDS = {
	-- Offense
	"FullDPS",
	"CombinedDPS",
	"TotalDPS",
	"TotalDotDPS",
	"WithIgniteDPS",
	"AverageDamage",
	"Speed",
	"ActionSpeedMod",
	"CritChance",
	"CritMultiplier",
	"HitChance",
	"AreaOfEffectMod",
	"ArmourBreakPerHit",
	"HeavyStunBuildupAvg",
	"ManaCost",
	"ManaPerSecondCost",
	"Cooldown",
	-- Pools & Resources
	"TotalEHP",
	"Life",
	"EnergyShield",
	"Mana",
	"Spirit",
	"SpiritUnreserved",
	"ChaosInoculation",
	-- Max Hits
	"PhysicalMaximumHitTaken",
	"FireMaximumHitTaken",
	"ColdMaximumHitTaken",
	"LightningMaximumHitTaken",
	"ChaosMaximumHitTaken",
	-- Mitigation
	"Armour",
	"PhysicalDamageReduction",
	"FireEffectiveAppliedArmour",
	"ColdEffectiveAppliedArmour",
	"LightningEffectiveAppliedArmour",
	"Evasion",
	"EvadeChance",
	"DeflectChance",
	"BlockChance",
	"EffectiveBlockChance",
	"EffectiveSpellBlockChance",
	-- Sustain & Recovery
	"LifeRegenRecovery",
	"LifeLeechRateTotal",
	"LifeOnHitRate",
	"LifeOnBlock",
	"LifeRecoup",
	"EnergyShieldRegenRecovery",
	"EnergyShieldRecharge",
	"ManaRegenRecovery",
	"ManaLeechRateTotal",
	"ManaOnHitRate",
	-- Resists, Overcaps & Dynamic Caps
	"FireResist",
	"FireResistOverCap",
	"FireResistMax",
	"ColdResist",
	"ColdResistOverCap",
	"ColdResistMax",
	"LightningResist",
	"LightningResistOverCap",
	"LightningResistMax",
	"ChaosResist",
	"ChaosResistOverCap",
	"ChaosResistMax",
	-- Thresholds & Avoidance
	"StunThreshold",
	"AilmentThreshold",
	"StunAvoidChance",
	"FreezeAvoidChance",
	"CritExtraDamageReduction",
	-- Attributes & Build Global Reqs (numeric!)
	"Str",
	"Dex",
	"Int",
	"ReqStr",
	"ReqDex",
	"ReqInt",
	-- Utility
	"EffectiveMovementSpeedMod",
	"LightRadiusMod",
	"EffectiveLootRarityMod",
	"PresenceRadiusMetres",
}

local function resolveCompareFields(params)
	if params and type(params.fields) == "table" and params.fields ~= json.null then
		return params.fields
	end
	if params and params.defaultFields == true then
		return DEFAULT_COMPARE_FIELDS
	end
	return nil
end

local function serializeBaseSkillsWire(baseSkills)
	local out = json.array({ })
	for i, sk in ipairs(baseSkills) do
		local entry = {
			index = sk.index,
			name = sk.name,
			isMain = sk.isMain,
			includeInFullDPS = sk.includeInFullDPS,
			baseDps = sk.baseDps,
			baseAvgHit = sk.baseAvgHit,
			baseSpeed = sk.baseSpeed,
			baseHitChance = sk.baseHitChance,
			baseCritChance = sk.baseCritChance,
			baseCritMulti = sk.baseCritMulti,
			baseManaCost = sk.baseManaCost,
			baseAoeMod = sk.baseAoeMod,
		}
		if (sk.baseIgniteDps or 0) ~= 0 then entry.baseIgniteDps = sk.baseIgniteDps end
		if (sk.baseBleedDps or 0) ~= 0 then entry.baseBleedDps = sk.baseBleedDps end
		if (sk.basePoisonDps or 0) ~= 0 then entry.basePoisonDps = sk.basePoisonDps end
		if (sk.baseDotDps or 0) ~= 0 then entry.baseDotDps = sk.baseDotDps end
		out[i] = entry
	end
	return out
end

local function extractItemSummary(item, potentialMode)
	local runeCount = json.null
	if type(item.runes) == "table" and #item.runes > 0 then
		local count = 0
		for _, r in ipairs(item.runes) do
			if type(r) == "string" and r ~= "" and r ~= "None" then
				count = count + 1
			end
		end
		if count > 0 or not (item.runeModLines and #item.runeModLines > 0) then
			runeCount = count
		end
	end
	local props = {
		quality = tonumber(item.quality) or 0,
		itemLevel = tonumber(item.itemLevel) or 0,
		corrupted = (item.corrupted == true) or (item.mirrored == true) or (item.sanctified == true),
		mirrored = item.mirrored == true,
		sanctified = item.sanctified == true,
		runeCount = runeCount,
		armour = 0,
		evasion = 0,
		energyShield = 0,
		blockChance = 0,
		pDps = 0,
		eDps = 0,
		cDps = 0,
		totalDps = 0,
		sockets = countNonJewelSockets(item),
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
	if potentialMode then
		return props
	end
	local canUseBonded = buildCanUseBonded()
	local defaultQuality = (main and main.defaultItemAffixQuality)
		or (mainObject and mainObject.main and mainObject.main.defaultItemAffixQuality)
		or 0.5
	for _, pair in ipairs(ITEM_SUMMARY_KIND_MAP) do
		local list = item[pair[1]]
		if type(list) == "table" then
			for _, m in ipairs(list) do
				if m and not m.disabled and m.line and m.line ~= "" and (not item.CheckModLineVariant or item:CheckModLineVariant(m)) then
					local bondedActive = true
					if m.bonded then
						bondedActive = canUseBonded
							or (item.socketedIdolsUseBondedModifiers == true and m.augmentType == "Idol" and not m.fromIdolUnlockSource)
					end
					if bondedActive then
						local line = m.line:gsub("{[%a_]+:?[^}]*}", "")
						if (m.range ~= nil or m.displayValueScalar ~= nil) and itemLib and itemLib.applyRange then
							local valueScalar = m.displayValueScalar and (m.valueScalar or 1) * m.displayValueScalar or m.valueScalar
							local okRange, applied = pcall(itemLib.applyRange, line, m.range or defaultQuality, valueScalar, m.corruptedRange)
							if okRange and type(applied) == "string" and applied ~= "" then
								line = applied
							end
						end
						line = StripEscapes(line):match("^%s*(.-)%s*$") or ""
						if line ~= "" then
							local kind = pair[2]
							if m.fractured then kind = "fractured" end
							if m.crafted then kind = "crafted" end
							props.mods[#props.mods + 1] = {
								line = line,
								kind = kind,
							}
						end
					end
				end
			end
		end
	end
	return props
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
	ensureRevMetaCache()
	local ks = cachedWeaponKeystones
	if not ks then
		local modDB = build.calcsTab and build.calcsTab.mainEnv and build.calcsTab.mainEnv.modDB
		ks = {
			giantsBlood = modDB and modDB:Flag(nil, "GiantsBlood") or false,
			instrumentsOfPower = modDB and modDB:Flag(nil, "InstrumentsOfPower") or false,
			lordOfTheWilds = modDB and modDB:Flag(nil, "LordOfTheWilds") or false,
			arcaneArchery = modDB and modDB:Flag(nil, "ArcaneArchery") or false,
		}
		cachedWeaponKeystones = ks
	end
	local allowOffHand =
		(item.base.type == "Bow" and offItem.type == "Quiver")
		or (ks.arcaneArchery and item.base.type == "Bow" and offItem.base.type == "Wand")
		or (ks.lordOfTheWilds and item.base.type == "Talisman" and offItem.base.type == "Sceptre" and offItem.rarity ~= "UNIQUE" and offItem.rarity ~= "RELIC")
		or (ks.instrumentsOfPower and item.base.type == "Staff" and offItem.base.type == "Focus")
		or (ks.giantsBlood and offItem.type ~= "Quiver" and (item.base.type == "Two Hand Sword" or item.base.type == "Two Hand Axe" or item.base.type == "Two Hand Mace"))
	if not allowOffHand then
		return offItem.name or offItem.baseName or "Offhand"
	end
	return nil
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

-- ===========================================================================
-- Fast-path calculation helpers:
--   1. performWithPreOffenceSnapshot: captures a shallow copy of player.output
--      immediately before calcs.offence() mutates it for mainSkill, allowing
--      eligible secondary skills on the same slotEnv to invoke calcs.offence()
--      directly without rebuilding initEnv / buffs / defence (0.000e+00 drift).
--   2. computeFullDPSReuse: mirrors Calcs.lua's calcFullDPS roll-up directly
--      from already-computed mainSkill (+ any directOffence FullDPS skills),
--      eliminating redundant full initEnv + perform passes per slot.
-- ===========================================================================

itemUsesAnyCondition = function(item, condSet)
	if not item then
		return false
	end
	local lists = { item.baseModList, item.modList }
	for _, mlist in ipairs(lists) do
		if type(mlist) == "table" then
			for _, mod in ipairs(mlist) do
				if type(mod) == "table" then
					for _, tag in ipairs(mod) do
						if type(tag) == "table" and tag.type == "Condition" then
							if tag.var and condSet[tag.var] then
								return true
							end
							if tag.varList then
								for _, v in ipairs(tag.varList) do
									if condSet[v] then return true end
								end
							end
						end
					end
				end
			end
		end
	end
	if type(item.slotModList) == "table" then
		for _, mlist in pairs(item.slotModList) do
			if type(mlist) == "table" then
				for _, mod in ipairs(mlist) do
					if type(mod) == "table" then
						for _, tag in ipairs(mod) do
							if type(tag) == "table" and tag.type == "Condition" then
								if tag.var and condSet[tag.var] then
									return true
								end
								if tag.varList then
									for _, v in ipairs(tag.varList) do
										if condSet[v] then return true end
									end
								end
							end
						end
					end
				end
			end
		end
	end
	return false
end

local function isSkillStatSafeForDirectOffence(skill, calcs)
	if not skill or skill.minion or skill.triggeredBy or (skill.skillData and skill.skillData.triggered) then
		return false
	end
	if calcs and calcs.hasTriggerConfig and calcs.hasTriggerConfig(skill) then
		return false
	end
	local st = skill.skillTypes
	if st then
		if (SkillType.Grenade and st[SkillType.Grenade])
			or (SkillType.Bear and st[SkillType.Bear])
			or (SkillType.Wolf and st[SkillType.Wolf])
			or (SkillType.Wyvern and st[SkillType.Wyvern])
			or (SkillType.Vaal and st[SkillType.Vaal])
		then
			return false
		end
	end
	local sf = skill.activeEffect and skill.activeEffect.statSet and skill.activeEffect.statSet.skillFlags
	if not sf or sf.totem or sf.trap or sf.mine or sf.minion or sf.fakeHit then
		return false
	end
	local ml = skill.skillModList
	if ml then
		if ml:Flag(nil, "Cruelty")
			or ml:Flag(nil, "SupportedByNightblade")
			or ml:Flag(nil, "HasTrauma")
			or ml:Sum("BASE", nil, "Multiplier:TraumaStacks") ~= 0
			or ml:Sum("BASE", nil, "Multiplier:VoltaxicWaitingStages") ~= 0
			or ml:Sum("BASE", nil, "MomentumStacksMax") > 0
		then
			return false
		end
	end
	return true
end

local function checkEnvSafeForDirectOffence(slotEnv, calcs, repItem)
	if not slotEnv or slotEnv.minion or not slotEnv._bridgePreOffOut then
		return false
	end
	captureSharedEnvAccelMeta(slotEnv)
	if slotEnv._bridgeHasSocketOrGroupMods then
		return false
	end
	local mainSkill = slotEnv.player and slotEnv.player.mainSkill
	if not isSkillStatSafeForDirectOffence(mainSkill, calcs) then
		return false
	end
	local modDB = slotEnv.modDB
	local enemyDB = slotEnv.enemyDB
	if not modDB or not enemyDB then
		return false
	end
	-- Guard the rare CalcPerform/CalcOffence mainSkill-coupled modifiers
	if modDB:Flag(nil, "Fanaticism")
		or modDB:Flag(nil, "CritAlwaysAltAilments")
		or modDB:Flag(nil, "ChecksHighestDamage")
		or modDB:HasMod("BASE", nil, "Multiplier:ExtraConsumablePowerCharges")
		or modDB:HasMod("BASE", nil, "Multiplier:MomentumStacks")
		or modDB:HasMod("FLAG", nil, "AbyssalWasted")
		or enemyDB:HasMod("FLAG", nil, "AbyssalWasted")
		or enemyDB:GetCondition("Chilled")
		or enemyDB:GetCondition("Shocked")
		or enemyDB:GetCondition("ArmourBrokenBelowZeroMax")
		or modDB:Flag(nil, "Condition:OneSecondAttackTime")
	then
		return false
	end
	if enemyDB:Sum("BASE", nil, "ChillVal", "ShockVal") > 0 then
		return false
	end
	return true
end

local function canUseDirectOffenceForSkill(slotEnv, calcs, mainSkill, activeSkill, repItem, condCheckCache)
	if not activeSkill or not isSkillStatSafeForDirectOffence(activeSkill, calcs) then
		return false
	end
	local msf = mainSkill.activeEffect.statSet.skillFlags
	local asf = activeSkill.activeEffect.statSet.skillFlags
	local mst = mainSkill.skillTypes or { }
	local ast = activeSkill.skillTypes or { }
	local mainEnv = build and build.calcsTab and build.calcsTab.mainEnv
	local condsUsed = mainEnv and mainEnv.conditionsUsed
	local function condReferenced(condName)
		if condCheckCache[condName] ~= nil then
			return condCheckCache[condName]
		end
		local used = (condsUsed and condsUsed[condName] ~= nil)
			or itemUsesAnyCondition(repItem, { [condName] = true })
		condCheckCache[condName] = used
		return used
	end
	if (msf.attack and true or false) ~= (asf.attack and true or false) then
		if condReferenced("AttackedRecently") then
			return false
		end
	end
	if (msf.spell and true or false) ~= (asf.spell and true or false) then
		if condReferenced("CastSpellRecently") or condReferenced("HitSpellRecently") then
			return false
		end
	end
	if (msf.hit and true or false) ~= (asf.hit and true or false) then
		if condReferenced("HitRecently") or condReferenced("HitSpellRecently") then
			return false
		end
	end
	if (mst[SkillType.Movement] and true or false) ~= (ast[SkillType.Movement] and true or false) then
		if condReferenced("UsedMovementSkillRecently") then
			return false
		end
	end
	if (mst[SkillType.Channel] and true or false) ~= (ast[SkillType.Channel] and true or false) then
		if condReferenced("Channelling") then
			return false
		end
	end
	return true
end

local function runPerformCapturingPreOffence(calcs, slotEnv, skipEHP)
	local origMainSkill = slotEnv and slotEnv.player and slotEnv.player.mainSkill or nil
	B.capturePreOffEnv = slotEnv
	B.capturedPreOffOut = nil
	B.capturedPreOffConds = nil
	B.capturedDefSkipSafe = false
	local okPerf, perfErr = pcall(calcs.perform, slotEnv, skipEHP)
	local preOffOut = B.capturedPreOffOut
	local preOffDefConds = B.capturedPreOffConds
	local defSkipSafe = B.capturedDefSkipSafe
	B.capturePreOffEnv = nil
	B.capturedPreOffOut = nil
	B.capturedPreOffConds = nil
	B.capturedDefSkipSafe = false
	if okPerf then
		slotEnv._bridgePreOffOut = preOffOut
		slotEnv._bridgePreOffDefConds = preOffDefConds
		slotEnv._bridgeDefSkipSafe = defSkipSafe
		slotEnv._bridgeOrigMainSkill = origMainSkill
	end
	return okPerf, perfErr
end

local reusedDirectOut = { }

local function runDirectOffence(calcs, slotEnv, activeSkill, reuseBuf)
	local preOffOut = slotEnv._bridgePreOffOut
	local outCopy
	if reuseBuf then
		tableClear(reusedDirectOut)
		outCopy = reusedDirectOut
	else
		outCopy = { }
	end
	for k, v in pairs(preOffOut) do
		outCopy[k] = v
	end
	local prevOut = slotEnv.player.output
	local prevMain = slotEnv.player.mainSkill
	local prevSkillModList = activeSkill and activeSkill.skillModList or nil
	if activeSkill and activeSkill.baseSkillModList then
		local freshModList = new("ModList"):ModList(activeSkill.baseSkillModList)
		if prevSkillModList and prevSkillModList ~= activeSkill.baseSkillModList then
			for i = 1, #prevSkillModList do
				freshModList[i] = prevSkillModList[i]
			end
			if type(prevSkillModList.conditions) == "table" then
				for ck, cv in pairs(prevSkillModList.conditions) do
					freshModList.conditions[ck] = cv
				end
			end
			if type(prevSkillModList.multipliers) == "table" then
				for mk, mv in pairs(prevSkillModList.multipliers) do
					freshModList.multipliers[mk] = mv
				end
			end
		end
		activeSkill.skillModList = freshModList
	end
	slotEnv.player.output = outCopy
	slotEnv.player.mainSkill = activeSkill
	local ok = pcall(calcs.offence, slotEnv, slotEnv.player, activeSkill)
	if activeSkill and activeSkill.baseSkillModList then
		activeSkill.skillModList = prevSkillModList
	end
	slotEnv.player.output = prevOut
	slotEnv.player.mainSkill = prevMain
	if ok then
		return outCopy
	end
	return nil
end

local function accumulateFullDPSActor(acc, out, count, dotScale)
	if type(out) ~= "table" then
		return
	end
	if out.TotalDPS and out.TotalDPS > 0 then
		acc.combinedDPS = acc.combinedDPS + out.TotalDPS * count
	end
	local bleed = out.BleedDPS
	if bleed and bleed > acc.bleedDPS then acc.bleedDPS = bleed end
	local ignite = out.IgniteDPS
	if ignite and ignite > acc.igniteDPS then acc.igniteDPS = ignite end
	local burning = out.BurningGroundDPS
	if burning and burning > acc.burningGroundDPS then acc.burningGroundDPS = burning end
	local poison = out.PoisonDPS
	if poison then
		if out.GasCloudPoison then
			if poison > acc.gasCloudPoisonDPS then acc.gasCloudPoisonDPS = poison end
		elseif out.NecroticPoison then
			if poison > 0 then acc.necroticPoisonDPS = acc.necroticPoisonDPS + poison * count end
		else
			if poison > acc.poisonDPS then acc.poisonDPS = poison end
		end
	end
	local caustic = out.CausticGroundDPS
	if caustic and caustic > acc.causticGroundDPS then acc.causticGroundDPS = caustic end
	local impale = out.ImpaleDPS
	if impale and impale > 0 then acc.impaleDPS = acc.impaleDPS + impale * count end
	local decay = out.DecayDPS
	if decay and decay > 0 then acc.decayDPS = acc.decayDPS + decay end
	local cull = out.CullMultiplier
	if cull and cull > 1 and cull > acc.cullingMulti then acc.cullingMulti = cull end
	if out.TotalDot and out.TotalDot > 0 and dotScale then
		acc.dotDPS = acc.dotDPS + out.TotalDot * dotScale
	end
end

-- Attempts to compute exact FullDPS/FullDotDPS reusing slotEnv's already-evaluated
-- mainSkill output (+ directOffence for any additional same-set FullDPS skills).
-- Returns (combinedDPS, totalDotDPS) on exact fast-path success, or nil to fall back
-- to calcs.calcFullDPS().
local function tryComputeFullDPSFast(calcs, slotEnv, mainOut, repItem, directSafe, condCheckCache, precomputedGroupOut)
	if not calcs or not slotEnv or not slotEnv.player or not slotEnv.player.activeSkillList or not calcs.getActiveSkillCount then
		return nil
	end
	local fullSkills = { }
	local mainSkill = slotEnv.player.mainSkill
	local ws = slotEnv.weaponSet
	for _, as in ipairs(slotEnv.player.activeSkillList) do
		if as.socketGroup and as.socketGroup.includeInFullDPS then
			if as.socketGroup.usingSkillSet ~= ws then
				return nil -- cross-weapon-set FullDPS: let calcs.calcFullDPS handle it
			end
			if as.triggeredBy or (as.skillData and as.skillData.triggered) or (calcs.hasTriggerConfig and calcs.hasTriggerConfig(as)) then
				return nil
			end
			if as ~= mainSkill then
				if not directSafe or not canUseDirectOffenceForSkill(slotEnv, calcs, mainSkill, as, repItem, condCheckCache) then
					return nil
				end
			end
			fullSkills[#fullSkills + 1] = as
		end
	end
	if #fullSkills == 0 then
		return nil
	end
	local acc = {
		combinedDPS = 0,
		bleedDPS = 0,
		igniteDPS = 0,
		burningGroundDPS = 0,
		poisonDPS = 0,
		gasCloudPoisonDPS = 0,
		necroticPoisonDPS = 0,
		causticGroundDPS = 0,
		impaleDPS = 0,
		decayDPS = 0,
		dotDPS = 0,
		cullingMulti = 0,
	}
	for _, as in ipairs(fullSkills) do
		local count, enabled = calcs.getActiveSkillCount(as)
		if enabled then
			local playerOut, minionOut
			if as == mainSkill then
				playerOut = mainOut
				minionOut = (as.minion or slotEnv.minion) and slotEnv.minion and slotEnv.minion.output or nil
			else
				playerOut = runDirectOffence(calcs, slotEnv, as)
				if not playerOut then
					return nil
				end
				if precomputedGroupOut then
					precomputedGroupOut[as] = playerOut
				end
			end
			if minionOut then
				accumulateFullDPSActor(acc, minionOut, count, 1)
				if as.activeEffect and as.activeEffect.grantedEffect and as.activeEffect.grantedEffect.name == "Absolution"
					and slotEnv.modDB and slotEnv.modDB:Flag(false, "Condition:AbsolutionSkillDamageCountedOnce")
				then
					count = 1
				end
			end
			local dotCanStack = as.activeEffect and as.activeEffect.statSet and as.activeEffect.statSet.skillFlags and as.activeEffect.statSet.skillFlags.DotCanStack
			accumulateFullDPSActor(acc, playerOut, count, dotCanStack and count or 1)
		end
	end
	local totalDot = acc.bleedDPS + acc.igniteDPS + acc.burningGroundDPS + acc.poisonDPS
		+ acc.gasCloudPoisonDPS + acc.necroticPoisonDPS + acc.causticGroundDPS + acc.decayDPS + acc.dotDPS
	local dotCap = (data and data.misc and data.misc.DotDpsCap) or totalDot
	if totalDot > dotCap then
		totalDot = dotCap
	end
	local combined = acc.combinedDPS + acc.impaleDPS + totalDot
	if acc.cullingMulti > 0 then
		combined = combined + combined * (acc.cullingMulti - 1)
	end
	return combined, totalDot
end

local function buildGroupActiveSkillMap(env)
	local map = { }
	if not env or not env.player or not env.player.activeSkillList then
		return map
	end
	local counts = { }
	for _, activeSkill in ipairs(env.player.activeSkillList) do
		local grp = activeSkill.socketGroup
		if grp and (not activeSkill.actor or activeSkill.actor == env.player) then
			local c = (counts[grp] or 0) + 1
			counts[grp] = c
			local targetIdx = grp.mainActiveSkill or 1
			if c == 1 or c == targetIdx then
				map[grp] = activeSkill
			end
		end
	end
	return map
end

local function getOrComputeFallbackJewelSlot(item)
	ensureRevMetaCache()
	if cachedFallbackJewelChecked then
		if cachedFallbackJewelSlot and cachedFallbackJewelNode
			and build.itemsTab:IsItemValidForSlot(item, cachedFallbackJewelSlot)
		then
			return cachedFallbackJewelSlot, cachedFallbackJewelNode
		end
	end
	local sumX, sumY, count = 0, 0, 0
	if build.spec.allocNodes then
		for _, anode in pairs(build.spec.allocNodes) do
			if type(anode) == "table" and anode.ascendancyName == nil
				and isFiniteNumber(anode.x) and isFiniteNumber(anode.y)
			then
				sumX = sumX + anode.x
				sumY = sumY + anode.y
				count = count + 1
			end
		end
		if count == 0 then
			for _, anode in pairs(build.spec.allocNodes) do
				if type(anode) == "table" and isFiniteNumber(anode.x) and isFiniteNumber(anode.y) then
					sumX = sumX + anode.x
					sumY = sumY + anode.y
					count = count + 1
				end
			end
		end
	end
	local cx = count > 0 and (sumX / count) or nil
	local cy = count > 0 and (sumY / count) or nil
	local bestTier, bestSlotName, bestNode, bestDistSq = nil, nil, nil, nil
	local fallbackTier, fallbackSlotName, fallbackNode = nil, nil, nil
	for _, slot in ipairs(build.itemsTab.orderedSlots) do
		if slot.nodeId ~= nil then
			local snode = build.spec.nodes[slot.nodeId]
			if snode ~= nil and build.itemsTab:IsItemValidForSlot(item, slot.slotName) then
				local tier = 3
				if snode.ascendancyName == nil then
					if not snode.sinister and not snode.containJewelSocket and not snode.charmSocket and snode.path ~= nil then
						tier = 1
					else
						tier = 2
					end
				end
				if fallbackTier == nil or tier < fallbackTier then
					fallbackTier = tier
					fallbackSlotName = slot.slotName
					fallbackNode = snode
				end
				if cx ~= nil and cy ~= nil and isFiniteNumber(snode.x) and isFiniteNumber(snode.y) then
					local dx = snode.x - cx
					local dy = snode.y - cy
					local distSq = dx * dx + dy * dy
					if bestTier == nil or tier < bestTier or (tier == bestTier and distSq < bestDistSq) then
						bestTier = tier
						bestDistSq = distSq
						bestSlotName = slot.slotName
						bestNode = snode
					end
				end
			end
		end
	end
	local chosenSlot = bestSlotName or fallbackSlotName
	local chosenNode = bestNode or fallbackNode
	cachedFallbackJewelSlot = chosenSlot
	cachedFallbackJewelNode = chosenNode
	cachedFallbackJewelChecked = true
	return chosenSlot, chosenNode
end

-- Consolidated Stage-3 compare accelerators (stored on one local table to keep
-- top-level chunk locals well below LuaJIT's 200-local limit).
local A = {
	itemSwapAccel = {
		nodeAlloc = true,
		requirementsGems = true,
		skills = true,
	},
	itemSwapSlots = {
		["Boots"] = true,
		["Gloves"] = true,
		["Helmet"] = true,
		["Body Armour"] = true,
		["Belt"] = true,
		["Amulet"] = true,
		["Ring 1"] = true,
		["Ring 2"] = true,
		["Ring 3"] = true,
	},
	skillOrTreeMods = {
		GrantedPassive = true,
		GrantedAscendancyNode = true,
		ExtraJewelFunc = true,
		Keystone = true,
		AdditionalRingSlot = true,
		CanNotUseHelm = true,
		CanNotUseHelmet = true,
		CanNotUseBody = true,
		CanNotUseRightRing = true,
		CanNotUseLeftRing = true,
		DisablesItem = true,
		RemnantsAffectAllies = true,
		GemProperty = true,
		SocketProperty = true,
		GroupProperty = true,
		ExtraSkill = true,
		ExtraSupport = true,
		LinkedSupport = true,
		ExtraSkillMod = true,
		ExtraSkillStat = true,
		ExtraEmpowerMod = true,
		DisableSkill = true,
		EnableSkill = true,
		SkillData = true,
		SkillType = true,
		AddSkillType = true,
		ProjectileCount = true,
		MaxStagesPerAdditionalProjectile = true,
		ActiveMineCount = true,
		GemLevel = true,
		GemGlobalLevel = true,
		GemSupportLevel = true,
		GemQuality = true,
		GemGlobalQuality = true,
		Thorns = true,
		EnemyExplode = true,
		CanExplode = true,
		UseFacebreakerItemDamage = true,
		UseHollowPalmDamage = true,
		CanAttackAsOneHandMaceUnarmed = true,
		GrenadesUseMainHandMartialWeapon = true,
		EffectOfBonusesFromQuiver = true,
		EffectOfBonusesFromAmulet = true,
		EffectOfBonusesFromWand = true,
		EffectOfBonusesFromFocus = true,
		CannotGainSpiritFromEquipment = true,
		SocketRunesOnCharacter = true,
		GiantsBlood = true,
		InstrumentsOfPower = true,
		LordOfTheWilds = true,
		ArcaneArchery = true,
	},
	pooledMinionDB = nil,
	pooledMinionOut = { },
	pooledMinionSkillFlags = { },
	pooledMinionSkillData = { },
}

function A.itemAffectsSkillOrTreeSetup(item)
	if not item then
		return false
	end
	if item.name and item.name:find("Kalandra's Touch", 1, true) then
		return true
	end
	local function scanModList(ml)
		if type(ml) ~= "table" then
			return false
		end
		for i = 1, #ml do
			local mod = ml[i]
			if type(mod) == "table" then
				for ti = 1, #mod do
					if type(mod[ti]) == "table" and mod[ti].type == "DisablesItem" then
						return true
					end
				end
				local mn = mod.name
				if mod.type == "LIST" then
					-- ExtraSkill is only consumed in mode=="MAIN" (or Weapon 1 Dancing Dervish);
					-- non-weapon CALCULATOR item swaps never mutate socketGroupList from ExtraSkill.
					if mn ~= "ExtraSkill" then
						return true
					end
				elseif type(mn) == "string" then
					if A.skillOrTreeMods[mn]
						or mn:find("MaxStages", 1, true)
						or mn:find("MinimumStage", 1, true)
						or mn:find("Empower", 1, true)
						or mn:find("Thorns", 1, true)
					then
						return true
					end
				end
			end
		end
		return false
	end
	if scanModList(item.baseModList) or scanModList(item.modList) then
		return true
	end
	if type(item.slotModList) == "table" then
		for _, ml in pairs(item.slotModList) do
			if scanModList(ml) then
				return true
			end
		end
	end
	return false
end

function A.itemAffectsMinionOrBuffs(item)
	if not item then
		return false
	end
	local function scanModList(ml)
		if type(ml) ~= "table" then
			return false
		end
		for i = 1, #ml do
			local mod = ml[i]
			if type(mod) == "table" then
				local mn = mod.name
				if mod.type == "LIST" then
					if mn ~= "ExtraSkill" then
						return true
					end
				elseif type(mn) == "string" then
					if mn:find("Minion", 1, true)
						or mn:find("Companion", 1, true)
						or mn:find("Allies", 1, true)
						or mn:find("Ally", 1, true)
						or mn:find("Aura", 1, true)
						or mn:find("Buff", 1, true)
						or mn:find("Warcry", 1, true)
						or mn:find("Cost", 1, true)
						or mn:find("Reserv", 1, true)
						or mn:find("Curse", 1, true)
						or mn:find("Exposure", 1, true)
						or mn:find("Wither", 1, true)
						or mn:find("Shock", 1, true)
						or mn:find("Chill", 1, true)
						or mn:find("Flask", 1, true)
						or mn:find("Link", 1, true)
						or mn:find("Gem", 1, true)
						or mn:find("Skill", 1, true)
						or mn:find("Presence", 1, true)
						or mn:find("Banner", 1, true)
						or mn:find("Cooldown", 1, true)
						or mn:find("Duration", 1, true)
						or mn:find("Magnitude", 1, true)
						or mn:find("Remnant", 1, true)
					then
						return true
					end
				end
			end
		end
		return false
	end
	if scanModList(item.baseModList) or scanModList(item.modList) then
		return true
	end
	if type(item.slotModList) == "table" then
		for _, ml in pairs(item.slotModList) do
			if scanModList(ml) then
				return true
			end
		end
	end
	return false
end

function A.isNonRadiusJewel(item)
	if not item or item.type ~= "Jewel" then
		return false
	end
	if item.jewelRadiusIndex ~= nil then
		return false
	end
	if item.base and (item.base.subType == "Radius" or item.base.subType == "Timeless") then
		return false
	end
	if item.jewelData and (item.jewelData.funcList or item.jewelData.timeLostJewelRadiusOverride) then
		return false
	end
	return true
end

function A.isWeaponOrOffhandSlot(sname)
	return type(sname) == "string" and (sname:sub(1, 8) == "Weapon 1" or sname:sub(1, 8) == "Weapon 2")
end

function A.isWeaponDataAccelSafe(item)
	if not item then
		return false
	end
	if item.name == "The Iron Mass, Gladius" then
		return false
	end
	if type(item.grantedSkills) == "table" and item.grantedSkills[1] and item.grantedSkills[1].skillId == "UniqueAnimateWeapon" then
		return false
	end
	if type(item.weaponData) == "table" then
		for i = 1, 2 do
			local wd = item.weaponData[i]
			if type(wd) == "table" and (wd.countsAsDualWielding or wd.countsAsAll1H or wd.cannotUseGemTag or wd.asThoughUsing) then
				return false
			end
		end
	end
	return true
end

function A.canUseItemSwapAccel(sname, item, eqItem, slotOverride)
	if slotOverride and slotOverride.addNodes ~= nil then
		return false
	end
	if A.itemAffectsSkillOrTreeSetup(item) or A.itemAffectsSkillOrTreeSetup(eqItem) then
		return false
	end
	if A.itemSwapSlots[sname] then
		return (not item or (item.type ~= "Jewel" and item.type ~= "Flask" and item.type ~= "Charm"))
	end
	if item and item.type == "Jewel" then
		return A.isNonRadiusJewel(item) and (eqItem == nil or A.isNonRadiusJewel(eqItem))
	end
	if item == nil and eqItem and eqItem.type == "Jewel" then
		return A.isNonRadiusJewel(eqItem)
	end
	if A.isWeaponOrOffhandSlot(sname)
		and item ~= nil and eqItem ~= nil
		and item.type == eqItem.type
		and item.base and eqItem.base and item.base.type == eqItem.base.type
		and A.isWeaponDataAccelSafe(item) and A.isWeaponDataAccelSafe(eqItem)
	then
		if item.type == "Sceptre" then
			local itemUniq = (item.rarity == "UNIQUE" or item.rarity == "RELIC")
			local eqUniq = (eqItem.rarity == "UNIQUE" or eqItem.rarity == "RELIC")
			if itemUniq ~= eqUniq then
				return false
			end
		end
		return true
	end
	return false
end

function A.snapshotTemplateSkills(e)
	local skillSnaps = { }
	local hasMinionUseWeapon = false
	for i, as in ipairs(e.player.activeSkillList) do
		local sdCopy = { }
		if type(as.skillData) == "table" then
			for k, v in pairs(as.skillData) do
				sdCopy[k] = v
			end
			if as.skillData.minionUseBowAndQuiver then
				hasMinionUseWeapon = true
			end
		end
		local sfCopy = { }
		local ss = as.activeEffect and as.activeEffect.statSet
		if ss and type(ss.skillFlags) == "table" then
			for k, v in pairs(ss.skillFlags) do
				sfCopy[k] = v
			end
		end
		local mutBase = nil
		local bml = as.baseSkillModList
		if type(bml) == "table" then
			for j = 1, #bml do
				local m = bml[j]
				if type(m) == "table" and B.isMutablePlayerModName(m.name) then
					mutBase = mutBase or { }
					mutBase[#mutBase + 1] = { idx = j, mod = B.cloneModTable(m) }
				end
			end
		end
		skillSnaps[i] = { skillData = sdCopy, skillFlags = sfCopy, mutableBaseMods = mutBase }
	end
	return skillSnaps, hasMinionUseWeapon
end

function A.refreshAccelWeaponData(tplEntry, e)
	if not (e and e.player and type(e.player.itemList) == "table") then
		return
	end
	local w1 = e.player.itemList["Weapon 1"]
	local w2 = e.player.itemList["Weapon 2"]
	local wd1 = (w1 and w1.weaponData and w1.weaponData[1]) or tplEntry.unarmedWeaponData1
	e.player.weaponData1 = wd1
	if wd1 and wd1.countsAsDualWielding and w1 and w1.weaponData then
		e.player.weaponData2 = w1.weaponData[2] or { }
	elseif w2 and w2.weaponData then
		e.player.weaponData2 = w2.weaponData[2] or { }
	else
		e.player.weaponData2 = { }
	end
end

function A.itemHasSlotNumberTag(item)
	if not item then
		return false
	end
	local function scan(ml)
		if type(ml) ~= "table" then
			return false
		end
		for i = 1, #ml do
			local mod = ml[i]
			if type(mod) == "table" then
				for ti = 1, #mod do
					local tag = mod[ti]
					if type(tag) == "table" and (tag.type == "SlotNumber" or tag.type == "DisablesItem") then
						return true
					end
				end
			end
		end
		return false
	end
	return scan(item.baseModList) or scan(item.modList)
end

function A.getEmptySlotDedupKey(sname, slotObj, slotItem, eqItem, simNode, slotWeaponSet, activeWeaponSet)
	if eqItem ~= nil or simNode ~= nil or not slotObj or not slotItem or slotItem.slotModList ~= nil then
		return nil
	end
	local mainEnv = build and build.calcsTab and build.calcsTab.mainEnv
	local wsKey = tostring(slotWeaponSet or activeWeaponSet)
	if slotItem.type == "Jewel" then
		if not A.isNonRadiusJewel(slotItem) then
			return nil
		end
		if slotItem.jewelData and slotItem.jewelData.jewelIncEffectFromClassStart then
			return nil
		end
		if slotObj.nodeId == nil or slotObj.parentSlot ~= nil then
			return nil
		end
		local snode = build and build.spec and build.spec.nodes and build.spec.nodes[slotObj.nodeId]
		if not snode or snode.sinister or snode.containJewelSocket then
			return nil
		end
		if mainEnv and mainEnv.modDB and mainEnv.modDB:HasMod("LIST", nil, "ExtraJewelFunc") then
			return nil
		end
		return "Jewel:empty:" .. wsKey
	elseif sname == "Ring 1" or sname == "Ring 2" or sname == "Ring 3" then
		if slotItem.name and slotItem.name:find("Kalandra's Touch", 1, true) then
			return nil
		end
		if build and build.itemsTab and build.itemsTab.slots and build.itemsTab.items then
			for _, rName in ipairs({ "Ring 1", "Ring 2", "Ring 3" }) do
				local rSlot = build.itemsTab.slots[rName]
				local rIt = rSlot and rSlot.selItemId and rSlot.selItemId ~= 0 and build.itemsTab.items[rSlot.selItemId]
				if rIt and rIt.name and rIt.name:find("Kalandra's Touch", 1, true) then
					return nil
				end
			end
		end
		if mainEnv then
			if mainEnv.modDB and (mainEnv.modDB:Flag(nil, "CanNotUseLeftRing") or mainEnv.modDB:Flag(nil, "CanNotUseRightRing")) then
				return nil
			end
			if type(mainEnv.conditionsUsed) == "table" then
				for ck in pairs(mainEnv.conditionsUsed) do
					if type(ck) == "string" and ck:find("InRing ", 1, true) then
						return nil
					end
				end
			end
			if type(mainEnv.multipliersUsed) == "table" then
				for mk in pairs(mainEnv.multipliersUsed) do
					if type(mk) == "string" and mk:find("RunesSocketedInRing", 1, true) then
						return nil
					end
				end
			end
		end
		return "Ring:empty:" .. wsKey
	elseif slotItem.type == "Charm" then
		-- Never dedup empty Charm slots: PoB2 CalcPerform.lua fills charmLimit in
		-- ascending itemSlotIndex order, so empty Charm 1 vs empty Charm 3 behave
		-- differently when another Charm slot is occupied (at most 3 slots anyway).
		return nil
	elseif slotItem.type == "Flask" then
		if slotObj.parentSlot ~= nil or A.itemHasSlotNumberTag(slotItem) then
			return nil
		end
		if mainEnv and type(mainEnv.multipliersUsed) == "table" then
			for mk in pairs(mainEnv.multipliersUsed) do
				if type(mk) == "string" and mk:find("Flask", 1, true) and mk:find("MaxCharges", 1, true) then
					return nil
				end
			end
		end
		return "Flask:empty:" .. tostring(slotItem.base and slotItem.base.subType or "") .. ":" .. wsKey
	end
	return nil
end

function A.cloneCompEntryForSlot(src, sname)
	local copy = { }
	for k, v in pairs(src) do
		copy[k] = v
	end
	copy.slot = sname
	return copy
end

function B.isItemActiveInOtherSlot(itemId, excludeSlotName)
	if not (itemId and itemId ~= 0 and build and build.itemsTab and build.itemsTab.slots) then
		return false
	end
	for otherName, otherSlot in pairs(build.itemsTab.slots) do
		if otherName ~= excludeSlotName and otherSlot and otherSlot.active and otherSlot.selItemId == itemId then
			return true
		end
	end
	return false
end

function A.getOrBuildTemplateEnv(calcs, ws)
	local rev = build and build.outputRevision or 0
	local mainIdx = build and build.mainSocketGroup or 1
	local entry = cachedTemplateEnvByWS[ws]
	if entry and entry.build == build and entry.rev == rev and entry.mainIdx == mainIdx then
		return entry
	end
	local specEnv = getBaseDBSpecEnv()
	local okInit, e, cp, ce, cm = pcall(calcs.initEnv, build, "CALCULATOR", { weaponSet = ws }, specEnv)
	if not okInit or not e then
		return nil
	end
	if not specEnv then
		storeBaseDBCache(cp, ce, cm)
	end
	local mutableSnap = (cp == cachedBasePlayerDB and B.cachedBaseMutableSnap) or B.snapshotMutableBaseDB(cp, ce)
	captureSharedEnvAccelMeta(e)
	local safe = (e.weaponSetEnvs == nil)
		and (not e._bridgeHasSocketOrGroupMods)
		and (not e._bridgeHollowPalm)
		and (not (e._bridgeExtraJewelFuncs and #e._bridgeExtraJewelFuncs > 0))
		and (not e._bridgeOverrideConditions)
		and (not e.radiusJewelList or #e.radiusJewelList == 0)
		and (not e.extraRadiusNodeList or next(e.extraRadiusNodeList) == nil)
		and (not e.grantedPassives or next(e.grantedPassives) == nil)
		and (not e.modDB.conditions["AffectedByEnergyBlade"])
		and (not e.theIronMass)
		and (not e.weaponModList1)
		and (not e.modDB:Flag(nil, "UseFacebreakerItemDamage"))
		and (not e.modDB:Flag(nil, "UseHollowPalmDamage"))
		and (not e.modDB:Flag(nil, "CanAttackAsOneHandMaceUnarmed"))
		and (not e.modDB:Flag(nil, "SocketRunesOnCharacter"))
		and (not (e.allocNodes and e.allocNodes[39935] and e.allocNodes[39935].dn == "Necromantic Talisman"))
	local skillSnaps = nil
	local hasMinionUseWeapon = false
	local baseGemsLen = 0
	if safe and e.player and type(e.player.activeSkillList) == "table" then
		skillSnaps, hasMinionUseWeapon = A.snapshotTemplateSkills(e)
		if type(e.requirementsTableGems) == "table" then
			local n = #e.requirementsTableGems
			if n > 0 and e.requirementsTableGems[n] and e.requirementsTableGems[n].source == "Support Gems" then
				e.requirementsTableGems[n] = nil
				n = n - 1
			end
			baseGemsLen = n
		end
	end
	local unarmedWD1 = (e.data and e.data.unarmedWeaponData and e.data.unarmedWeaponData[e.classId])
		and copyTable(e.data.unarmedWeaponData[e.classId]) or { }
	entry = {
		build = build,
		rev = rev,
		mainIdx = mainIdx,
		env = e,
		cp = cp,
		ce = ce,
		cm = cm,
		mutableSnap = mutableSnap,
		mainSkill = e.player and e.player.mainSkill or nil,
		skillSnaps = skillSnaps,
		hasMinionUseWeapon = hasMinionUseWeapon,
		unarmedWeaponData1 = unarmedWD1,
		baseGemsLen = baseGemsLen,
		safe = safe,
	}
	cachedTemplateEnvByWS[ws] = entry
	return entry
end

function A.restoreTemplateSkillsAfterAccelInit(tplEntry, env)
	local snaps = tplEntry.skillSnaps
	local list = env and env.player and env.player.activeSkillList
	if not snaps or not list then
		return
	end
	for i = 1, #list do
		local as = list[i]
		local sn = snaps[i]
		if as and sn then
			local sd = as.skillData
			if type(sd) == "table" then
				tableClear(sd)
				for k, v in pairs(sn.skillData) do
					sd[k] = v
				end
			end
			local ss = as.activeEffect and as.activeEffect.statSet
			if ss and type(ss.skillFlags) == "table" then
				tableClear(ss.skillFlags)
				for k, v in pairs(sn.skillFlags) do
					ss.skillFlags[k] = v
				end
			end
			local mutBase = sn.mutableBaseMods
			local bml = as.baseSkillModList
			if mutBase and type(bml) == "table" then
				for j = 1, #mutBase do
					local entry = mutBase[j]
					bml[entry.idx] = B.cloneModTable(entry.mod)
				end
			end
		end
	end
end

function A.initEnvForSlotSwap(calcs, sname, item, eqItem, slotOverride)
	if A.canUseItemSwapAccel(sname, item, eqItem, slotOverride) then
		local tplEntry = A.getOrBuildTemplateEnv(calcs, slotOverride.weaponSet)
		if tplEntry and tplEntry.safe and tplEntry.env and tplEntry.mainSkill
			and not (A.isWeaponOrOffhandSlot(sname) and tplEntry.hasMinionUseWeapon)
		then
			local te = tplEntry.env
			te.player.mainSkill = tplEntry.mainSkill
			-- Leave te.minion nil before initEnv: wipeEnv indexes env.minion.modDB.mods,
			-- which does not exist until calcs.perform instantiates activeSkill.minion.modDB.
			te.minion = nil
			if type(te.requirementsTableGems) == "table" then
				for gi = #te.requirementsTableGems, tplEntry.baseGemsLen + 1, -1 do
					te.requirementsTableGems[gi] = nil
				end
			end
			B.restoreMutableBaseDB(tplEntry.cp, tplEntry.ce, tplEntry.mutableSnap)
			local okInit, e = pcall(calcs.initEnv, build, "CALCULATOR", slotOverride, {
				cachedPlayerDB = tplEntry.cp,
				cachedEnemyDB = tplEntry.ce,
				cachedMinionDB = tplEntry.cm,
				env = te,
				accelerate = A.itemSwapAccel,
			})
			if okInit and e then
				A.restoreTemplateSkillsAfterAccelInit(tplEntry, e)
				A.refreshAccelWeaponData(tplEntry, e)
				e.player.mainSkill = tplEntry.mainSkill
				e.override = slotOverride
				return e, tplEntry.cp, tplEntry.ce, tplEntry.cm
			end
			-- Drop partially wiped template env on error so it is never reused.
			cachedTemplateEnvByWS[slotOverride.weaponSet] = nil
		end
	end
	-- CRITICAL: When slotOverride.addNodes is set (simulated jewel socket preview),
	-- pass nil for specEnv so nodeAlloc runs cleanly and never pollute the base DB cache.
	local specEnv = (slotOverride.addNodes == nil) and getBaseDBSpecEnv() or nil
	local okInit, e, cp, ce, cm = pcall(calcs.initEnv, build, "CALCULATOR", slotOverride, specEnv)
	if okInit and e then
		if not specEnv and slotOverride.addNodes == nil then
			storeBaseDBCache(cp, ce, cm)
		end
		return e, cp, ce, cm
	end
	return nil, nil, nil, nil
end

function A.canUseDirectMinionCalc(slotEnv, snap, sname, item, oldItem)
	if not slotEnv or not snap or slotEnv.minion ~= nil or not slotEnv.player or not slotEnv.player.output then
		return false
	end
	if slotEnv.talismanModList or slotEnv.theIronMass then
		return false
	end
	if snap.hasRallyingCry and sname and sname:sub(1, 8) == "Weapon 1" then
		return false
	end
	if (slotEnv.player.output.WarcryPower or 0) ~= snap.warcryPower then
		return false
	end
	if type(slotEnv.buffs) == "table" then
		local count = 0
		for bk in pairs(slotEnv.buffs) do
			if not snap.buffKeys[bk] then
				return false
			end
			count = count + 1
		end
		if count ~= snap.buffCount then
			return false
		end
	elseif snap.buffCount ~= 0 then
		return false
	end
	if A.itemAffectsMinionOrBuffs(item) or A.itemAffectsMinionOrBuffs(oldItem) then
		return false
	end
	return true
end

function A.runDirectMinionBody(calcs, slotEnv, runMinion, mSkill)
	calcs.defence(slotEnv, runMinion)
	calcs.triggers(slotEnv, runMinion)
	calcs.offence(slotEnv, runMinion, mSkill)
end

function A.runDirectMinionCalc(calcs, slotEnv, snap)
	if not A.pooledMinionDB then
		A.pooledMinionDB = new("ModDB"):ModDB(snap.modDB)
	else
		tableClear(A.pooledMinionDB.mods)
		tableClear(A.pooledMinionDB.conditions)
		tableClear(A.pooledMinionDB.multipliers)
		A.pooledMinionDB.parent = snap.modDB
	end
	for k, v in pairs(snap.conditions) do
		A.pooledMinionDB.conditions[k] = v
	end
	for k, v in pairs(snap.multipliers) do
		A.pooledMinionDB.multipliers[k] = v
	end
	tableClear(A.pooledMinionOut)
	for k, v in pairs(snap.preDefOutput) do
		A.pooledMinionOut[k] = v
	end
	local runMinion = {
		type = snap.minionType,
		level = snap.minionLevel,
		minionData = snap.minionData,
		lifeTable = snap.lifeTable,
		hiddenDamageFixup = snap.hiddenDamageFixup,
		weaponData1 = snap.weaponData1,
		weaponData2 = snap.weaponData2,
		weaponRange1 = snap.weaponRange1,
		weaponRange2 = snap.weaponRange2,
		modDB = A.pooledMinionDB,
		output = A.pooledMinionOut,
		parent = slotEnv.player,
		enemy = slotEnv.enemy,
		itemList = { },
		activeSkillList = snap.activeSkillList or { snap.mainSkill },
	}
	A.pooledMinionDB.actor = runMinion
	local mSkill = snap.mainSkill
	local runSkillModList = new("ModList"):ModList(A.pooledMinionDB)
	for i = 1, #snap.skillMods do
		runSkillModList[i] = snap.skillMods[i]
	end
	local origActor = mSkill.actor
	local origSkillML = mSkill.skillModList
	local origBaseML = mSkill.baseSkillModList
	local origSkillData = mSkill.skillData
	local origStatSet = mSkill.activeEffect and mSkill.activeEffect.statSet
	local origFlags = origStatSet and origStatSet.skillFlags
	tableClear(A.pooledMinionSkillFlags)
	for k, v in pairs(snap.skillFlags) do
		A.pooledMinionSkillFlags[k] = v
	end
	tableClear(A.pooledMinionSkillData)
	if type(snap.skillData) == "table" then
		for k, v in pairs(snap.skillData) do
			A.pooledMinionSkillData[k] = v
		end
	end
	mSkill.actor = runMinion
	mSkill.skillModList = runSkillModList
	mSkill.baseSkillModList = runSkillModList
	mSkill.skillData = A.pooledMinionSkillData
	if origStatSet then
		origStatSet.skillFlags = A.pooledMinionSkillFlags
	end
	runMinion.mainSkill = mSkill
	slotEnv.minion = runMinion
	local ok = pcall(A.runDirectMinionBody, calcs, slotEnv, runMinion, mSkill)
	slotEnv.minion = nil
	mSkill.actor = origActor
	mSkill.skillModList = origSkillML
	mSkill.baseSkillModList = origBaseML
	mSkill.skillData = origSkillData
	if origStatSet then
		origStatSet.skillFlags = origFlags
	end
	if ok then
		return { Minion = A.pooledMinionOut }
	end
	return nil
end

-- ===========================================================================
-- Craft M0 helpers (single namespace table to stay well below LuaJIT's
-- 200-local chunk limit).
-- ===========================================================================

-- Craft table declared at top of bridge for shared standalone/RPC helpers.

function Craft.extractAnointNotable(eqItem)
	if not eqItem then
		return nil
	end
	local function scanModLines(list)
		if type(list) ~= "table" then
			return nil
		end
		for _, ml in ipairs(list) do
			local line = type(ml) == "table" and ml.line or (type(ml) == "string" and ml or nil)
			if type(line) == "string" then
				local cleaned = line:gsub("%b{}", ""):gsub("%s*%(%a+%)%s*$", ""):gsub("^%s+", ""):gsub("%s+$", "")
				local notable = cleaned:match("^[Aa][Ll][Ll][Oo][Cc][Aa][Tt][Ee][Ss]%s+(.+)$")
				if notable then
					notable = notable:gsub("^%s+", ""):gsub("%s+$", "")
					if notable ~= "" then
						return notable
					end
				end
			end
		end
		return nil
	end
	local found = scanModLines(eqItem.enchantModLines)
		or scanModLines(eqItem.implicitModLines)
	if found then
		return found
	end
	if type(eqItem.raw) == "string" then
		for line in eqItem.raw:gmatch("[^\r\n]+") do
			local low = line:lower()
			local isEnchantOrImplicit = low:find("{enchant}", 1, true) ~= nil
				or low:find("(enchant)", 1, true) ~= nil
				or low:find("{implicit}", 1, true) ~= nil
				or low:find("(implicit)", 1, true) ~= nil
			if isEnchantOrImplicit then
				local cleaned = line:gsub("%b{}", ""):gsub("%s*%(%a+%)%s*$", ""):gsub("^%s+", ""):gsub("%s+$", "")
				local notable = cleaned:match("^[Aa][Ll][Ll][Oo][Cc][Aa][Tt][Ee][Ss]%s+(.+)$")
				if notable then
					notable = notable:gsub("^%s+", ""):gsub("%s+$", "")
					if notable ~= "" then
						return notable
					end
				end
			end
		end
	end
	return nil
end

function Craft.injectAnointIntoRawText(itemText, notable)
	if type(itemText) ~= "string" or type(notable) ~= "string" or notable == "" then
		return itemText
	end
	local normalized = itemText:gsub("\r\n", "\n")
	if normalized:find("--------", 1, true) then
		local lines = { }
		for line in (normalized .. "\n"):gmatch("([^\n]*)\n") do
			lines[#lines + 1] = line
		end
		if #lines > 0 and lines[#lines] == "" then
			lines[#lines] = nil
		end
		-- Insert right after the separator following "Item Level:" (or after the first separator).
		local insertIdx = nil
		local seenItemLevel = false
		local firstSep = nil
		for i = 1, #lines do
			local l = lines[i]
			if l:match("^Item Level:") then
				seenItemLevel = true
			elseif l:match("^%-%-%-%-%-%-%-%-") then
				if not firstSep then
					firstSep = i
				end
				if seenItemLevel then
					insertIdx = i
					break
				end
			end
		end
		insertIdx = insertIdx or firstSep
		if insertIdx then
			table.insert(lines, insertIdx + 1, "Allocates " .. notable .. " (enchant)")
			table.insert(lines, insertIdx + 2, "--------")
			return table.concat(lines, "\n")
		end
		return normalized .. "\n--------\nAllocates " .. notable .. " (enchant)\n"
	end
	-- PoB internal XML raw format (uses "Implicits: N" and "{enchant}")
	local replaced = 0
	local out = normalized:gsub("Implicits:%s*(%d+)", function(n)
		replaced = replaced + 1
		return "Implicits: " .. tostring((tonumber(n) or 0) + 1) .. "\n{enchant}Allocates " .. notable
	end, 1)
	if replaced > 0 then
		return out
	end
	return normalized .. "\n{enchant}Allocates " .. notable .. "\n"
end

local function compareSingleItem(itemText, explicitSlot, fields, calcFunc, calcs, usedFullDPS, activeWeaponSet, getWeaponSetBaseline, groups, potentialMode, pinnedRotationGroups, omitBaseSkills)
	local item = new("Item"):Item(itemText)
	if not item.base then
		error("could not parse item text (unrecognised base type or format)", 0)
	end
	local pinnedSet = B.normalizeGroupIndexSet(pinnedRotationGroups)
	local emptySlotCache = { }

	-- Collect all compatible active/shown slots for the active calculation weapon set
	-- (supports Weapon Set 1/2/3, Ring 3, allocated Jewel sockets, and active Flask/Charm slots).
	local candidateSlots = { }
	local seen = { }
	local simulatedJewelNodeBySlot = nil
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
			local shown = isSlotActiveForWeaponSet(slot, activeWeaponSet)
			if shown and not seen[sname] and build.itemsTab:IsItemValidForSlot(item, sname) then
				seen[sname] = true
				candidateSlots[#candidateSlots + 1] = sname
			end
		end
		-- When the character has 0 allocated Jewel sockets (e.g. Campaign leveling),
		-- simulate socketing into ONE representative unallocated tree jewel socket closest
		-- to the allocated passive tree centroid so the player still sees real DPS/EHP numbers.
		if #candidateSlots == 0 and item.type == "Jewel" and build.spec and build.spec.nodes then
			local chosenSlot, chosenNode = getOrComputeFallbackJewelSlot(item)
			if chosenSlot and chosenNode then
				candidateSlots[#candidateSlots + 1] = chosenSlot
				simulatedJewelNodeBySlot = { [chosenSlot] = chosenNode }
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
					local shown = isSlotActiveForWeaponSet(slot, activeWeaponSet)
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
	local baseReqStr = (item.requirements and (item.requirements.strMod or item.requirements.str)) or 0
	local baseReqDex = (item.requirements and (item.requirements.dexMod or item.requirements.dex)) or 0
	local baseReqInt = (item.requirements and (item.requirements.intMod or item.requirements.int)) or 0
	local topReqStr, topReqDex, topReqInt = baseReqStr, baseReqDex, baseReqInt

	for _, sname in ipairs(candidateSlots) do
		local slotObj = build.itemsTab.slots[sname]
		local eqName = json.null
		local eqId = 0
		local eqItem = nil
		if slotObj and slotObj.selItemId and slotObj.selItemId ~= 0 and build.itemsTab.items[slotObj.selItemId] then
			eqId = slotObj.selItemId
			eqItem = build.itemsTab.items[eqId]
			eqName = eqItem.name
		end

		local slotWeaponSet = slotObj and slotObj.weaponSet or nil
		local wsBaseline = getWeaponSetBaseline(slotWeaponSet)
		local wsSkills = wsBaseline.skills
		local mainBase = wsBaseline.mainBase

		-- Auto-copy equipped Amulet anoint when evaluating an un-anointed, craftable Amulet
		-- drop so raw drops are never falsely penalized for missing `Allocates <Notable>`.
		-- Never inject an anoint onto Corrupted, Twice Corrupted, Mirrored, Sanctified, or
		-- Unidentified Amulets that cannot be instilled in PoE 2.
		local slotItem = item
		local copiedAnoint = nil
		if sname == "Amulet" and eqItem ~= nil then
			local isLockedOrUnid = (item.corrupted == true)
				or (item.mirrored == true)
				or (item.sanctified == true)
				or itemText:find("\nCorrupted", 1, true) ~= nil
				or itemText:find("\nTwice Corrupted", 1, true) ~= nil
				or itemText:find("\nMirrored", 1, true) ~= nil
				or itemText:find("\nSanctified", 1, true) ~= nil
				or itemText:find("\nUnidentified", 1, true) ~= nil
				or itemText:match("^Unidentified") ~= nil
			if not isLockedOrUnid and not itemText:lower():find("allocates ", 1, true) then
				local eqAnoint = Craft.extractAnointNotable(eqItem)
				if eqAnoint then
					local anointedText = Craft.injectAnointIntoRawText(itemText, eqAnoint)
					local okCopy, tmpItem = pcall(function()
						return new("Item"):Item(anointedText)
					end)
					if okCopy and tmpItem and tmpItem.base then
						slotItem = tmpItem
						copiedAnoint = eqAnoint
					end
				end
			end
		end

		local simNode = simulatedJewelNodeBySlot and simulatedJewelNodeBySlot[sname] or nil
		local emptyDedupKey = A.getEmptySlotDedupKey(sname, slotObj, slotItem, eqItem, simNode, slotWeaponSet, activeWeaponSet)
		if emptyDedupKey and emptySlotCache[emptyDedupKey] then
			comparisons[#comparisons + 1] = A.cloneCompEntryForSlot(emptySlotCache[emptyDedupKey], sname)
		else
		local slotOverride = {
			repSlotName = sname,
			repItem = slotItem,
			weaponSet = slotWeaponSet or activeWeaponSet,
		}
		if simNode then
			slotOverride.addNodes = { [simNode] = true }
		end
		local inactiveToggleKey = nil
		if slotObj and not slotObj.active then
			if slotItem.type == "Flask" then
				slotOverride.toggleFlask = slotItem
				if eqItem and eqItem.type == "Flask" and not B.isItemActiveInOtherSlot(eqId, sname) then
					inactiveToggleKey = "toggleFlask"
				end
			elseif slotItem.type == "Charm" then
				slotOverride.toggleCharm = slotItem
				if eqItem and eqItem.type == "Charm" and not B.isItemActiveInOtherSlot(eqId, sname) then
					inactiveToggleKey = "toggleCharm"
				end
			end
		end
		if inactiveToggleKey then
			local baseOv = {
				weaponSet = slotWeaponSet or activeWeaponSet,
				[inactiveToggleKey] = eqItem,
			}
			local baseOut, baseEnv, baseCp, baseCe, baseCm = B.computeOverrideBaselineOutput(calcs, calcFunc, baseOv, usedFullDPS)
			if baseOut then
				local basePrefer = isMinionDominant(baseOut)
				local baseHasOff = hasPrimaryOffence(baseOut)
				local baseSt = extractStatsForFields(baseOut, fields, basePrefer)
				B.stampSyntheticBaseFlags(baseSt, baseEnv and baseEnv.player and baseEnv.player.modDB)
				local baseSk = computeSkillSnapshots(calcFunc, baseOut, baseOv, baseEnv, baseCp, baseCe, baseCm)
				wsBaseline = {
					weaponSet = baseOv.weaponSet,
					output = baseOut,
					stats = baseSt,
					skills = baseSk,
					mainBase = findMainBaseSkill(baseSk),
					preferMinion = basePrefer,
					hasPrimaryOffence = baseHasOff,
					isDefault = false,
				}
				wsSkills = wsBaseline.skills
				mainBase = wsBaseline.mainBase
			end
		end

		-- Single calcs.initEnv + perform per candidate slot; reuse cached base ModDBs
		-- and (for eligible gear/jewels/same-type weapons without skill/tree side effects)
		-- reuse the per-weaponSet templateEnv with ITEM_SWAP_ACCEL to skip rebuilding
		-- all ActiveSkill objects & passive tree tables on every item swap.
		local slotEnv, cachedPlayerDB, cachedEnemyDB, cachedMinionDB
		local newOut
		local directSafe = false
		local condCheckCache = { }
		local precomputedGroupOut = { }
		if calcs then
			slotEnv, cachedPlayerDB, cachedEnemyDB, cachedMinionDB = A.initEnvForSlotSwap(calcs, sname, slotItem, eqItem, slotOverride)
			if slotEnv then
				slotEnv.triggerSourceCache = { }
				local okPerf = runPerformCapturingPreOffence(calcs, slotEnv, false)
				if okPerf and slotEnv.player and slotEnv.player.output then
					newOut = slotEnv.player.output
					directSafe = checkEnvSafeForDirectOffence(slotEnv, calcs, slotItem)
					if usedFullDPS then
						local fastCombined, fastDot = tryComputeFullDPSFast(
							calcs, slotEnv, newOut, slotItem, directSafe, condCheckCache, precomputedGroupOut
						)
						if fastCombined ~= nil then
							newOut.FullDPS = fastCombined
							newOut.FullDotDPS = fastDot
						else
							local fullSpecEnv = {
								env = nil,
								triggerSourceCache = slotEnv.triggerSourceCache,
							}
							if slotOverride.addNodes == nil then
								B.restoreMutableBaseDB(cachedPlayerDB, cachedEnemyDB, B.cachedBaseMutableSnap)
								fullSpecEnv.cachedPlayerDB = cachedPlayerDB
								fullSpecEnv.cachedEnemyDB = cachedEnemyDB
								fullSpecEnv.cachedMinionDB = cachedMinionDB
							end
							local okFull, fullDPS = pcall(calcs.calcFullDPS, build, "CALCULATOR", slotOverride, fullSpecEnv)
							if okFull and fullDPS then
								newOut.SkillDPS = fullDPS.skills
								newOut.FullDPS = fullDPS.combinedDPS
								newOut.FullDotDPS = fullDPS.TotalDotDPS
							else
								newOut = nil
								slotEnv = nil
								directSafe = false
							end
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
		local lockedStatPrefer = nil
		if wsBaseline.hasPrimaryOffence then
			lockedStatPrefer = wsBaseline.preferMinion
		end
		local newStats = extractStatsForFields(newOut, fields, lockedStatPrefer)
		local mainLockedPrefer = nil
		if mainBase and mainBase.dpsKey ~= nil then
			mainLockedPrefer = mainBase.dpsUseMinion
		end
		local mainMetrics = extractSkillMetrics(
			newOut,
			mainBase and mainBase.dpsKey or nil,
			mainLockedPrefer
		)
		local reqSlot = normalizeReqSlotName(sname)
		local hasStrReq = newOut and isFiniteNumber(newOut["StrRequirementsOn" .. reqSlot])
		local hasDexReq = newOut and isFiniteNumber(newOut["DexRequirementsOn" .. reqSlot])
		local hasIntReq = newOut and isFiniteNumber(newOut["IntRequirementsOn" .. reqSlot])
		local slotReqStr = hasStrReq and newOut["StrRequirementsOn" .. reqSlot] or baseReqStr
		local slotReqDex = hasDexReq and newOut["DexRequirementsOn" .. reqSlot] or baseReqDex
		local slotReqInt = hasIntReq and newOut["IntRequirementsOn" .. reqSlot] or baseReqInt
		local hasComputedReqs = (hasStrReq or hasDexReq or hasIntReq) and true or false
		-- CalcPerform.lua writes Str/Dex/IntRequirementsOn<Slot> BEFORE checking
		-- IgnoreAttributeRequirements and StrengthSatisfiesMeleeWeaponsAndSkills (Jarngreipr).
		-- Mirror those flags here so builds never receive false CAN'T EQUIP / BLOCKED verdicts.
		local ignoreAttrReqs = false
		local strSatisfiesReqs = false
		local reqModDB = (slotEnv and slotEnv.player and slotEnv.player.modDB)
			or (slotEnv and slotEnv.modDB)
			or (build.calcsTab and build.calcsTab.mainEnv and build.calcsTab.mainEnv.modDB)
		if reqModDB then
			if reqModDB:Flag(nil, "IgnoreAttributeRequirements") then
				slotReqStr, slotReqDex, slotReqInt = 0, 0, 0
				ignoreAttrReqs = true
				hasComputedReqs = true
			elseif reqModDB:Flag(nil, "StrengthSatisfiesMeleeWeaponsAndSkills") then
				local wti = item.base and item.base.weapon and data and data.weaponTypeInfo and data.weaponTypeInfo[item.base.type]
				if wti and wti.melee then
					strSatisfiesReqs = true
					hasComputedReqs = true
					local playerStr = (newOut and isFiniteNumber(newOut.Str)) and newOut.Str or 0
					if slotReqDex > 0 and playerStr >= slotReqDex then
						slotReqStr = math.max(slotReqStr, slotReqDex)
						slotReqDex = 0
					end
					if slotReqInt > 0 and playerStr >= slotReqInt then
						slotReqStr = math.max(slotReqStr, slotReqInt)
						slotReqInt = 0
					end
				end
			end
		end
		B.stampSyntheticBaseFlags(newStats, reqModDB)
		if ignoreAttrReqs then
			newStats.IgnoreAttributeRequirements = 1
		end
		if #comparisons == 0 then
			topReqStr, topReqDex, topReqInt = slotReqStr, slotReqDex, slotReqInt
		end

		-- In potentialMode (Q20/Rune preview), when FullDPS skills exist, scoring/tiering
		-- only sums includeInFullDPS (and pinnedRotationGroups) skills for rotation DPS;
		-- skip other non-FullDPS secondary calcs.
		local skipNonFullDPS = false
		if potentialMode then
			for _, sk in ipairs(wsSkills) do
				if sk.includeInFullDPS then
					skipNonFullDPS = true
					break
				end
			end
		end

		-- Evaluate all directOffence-eligible secondary skills FIRST while slotEnv is untouched,
		-- then run any fallback secondary skills (minions, triggers, cross-set) via SKILL_ACCEL.
		local groupSkillMap = slotEnv and buildGroupActiveSkillMap(slotEnv) or nil
		local mainSkillObj = slotEnv and slotEnv.player and slotEnv.player.mainSkill or nil
		local metricsByPos = { }
		local fallbackIndices = { }

		for pos, sk in ipairs(wsSkills) do
			if sk.isMain then
				metricsByPos[pos] = mainMetrics
			elseif skipNonFullDPS and not sk.includeInFullDPS and not (pinnedSet and pinnedSet[sk.index]) then
				metricsByPos[pos] = {
					dps = sk.baseDps, avg = sk.baseAvgHit, ign = sk.baseIgniteDps,
					bld = sk.baseBleedDps, psn = sk.basePoisonDps, dot = sk.baseDotDps,
					spd = sk.baseSpeed, hit = sk.baseHitChance, crit = sk.baseCritChance,
					critMul = sk.baseCritMulti, manaCost = sk.baseManaCost, aoe = sk.baseAoeMod,
				}
			else
				local grp = groups[sk.index]
				local skLockedPrefer = nil
				if sk.dpsKey ~= nil then
					skLockedPrefer = sk.dpsUseMinion
				end
				local as = groupSkillMap and grp and groupSkillMap[grp] or nil
				local preOut = as and precomputedGroupOut[as] or nil
				if preOut then
					metricsByPos[pos] = extractSkillMetrics(preOut, sk.dpsKey, skLockedPrefer)
				else
					local groupSet = (slotOverride and slotOverride.weaponSet and (not grp or grp["set" .. slotOverride.weaponSet] ~= false)) and slotOverride.weaponSet
						or (build.skillsTab and build.skillsTab.GetSocketGroupWeaponSet and grp and build.skillsTab:GetSocketGroupWeaponSet(grp))
						or (slotEnv and slotEnv.weaponSet)
					if directSafe and as and mainSkillObj and groupSet == slotEnv.weaponSet
						and canUseDirectOffenceForSkill(slotEnv, calcs, mainSkillObj, as, slotItem, condCheckCache)
					then
						local skOut = runDirectOffence(calcs, slotEnv, as, true)
						if skOut then
							metricsByPos[pos] = extractSkillMetrics(skOut, sk.dpsKey, skLockedPrefer)
						else
							fallbackIndices[#fallbackIndices + 1] = pos
						end
					else
						fallbackIndices[#fallbackIndices + 1] = pos
					end
				end
			end
		end

		local wsMinionSnaps = slotEnv and cachedMinionSnapsByWS[slotEnv.weaponSet] or nil
		for _, pos in ipairs(fallbackIndices) do
			local sk = wsSkills[pos]
			local skLockedPrefer = nil
			if sk.dpsKey ~= nil then
				skLockedPrefer = sk.dpsUseMinion
			end
			local skOut = nil
			local mSnap = wsMinionSnaps and wsMinionSnaps[sk.index] or nil
			if directSafe and mSnap and sk.dpsUseMinion and sk.baseManaCost == 0
				and A.canUseDirectMinionCalc(slotEnv, mSnap, sname, slotItem, eqItem)
			then
				skOut = A.runDirectMinionCalc(calcs, slotEnv, mSnap)
			end
			if not skOut then
				local skipPureMinionOff = (sk.dpsUseMinion == true and sk.baseManaCost == 0)
				skOut = runSecondarySkillCalc(
					calcs, calcFunc, slotEnv, cachedPlayerDB, cachedEnemyDB, cachedMinionDB,
					slotOverride, sk.index, groups[sk.index], nil, skipPureMinionOff
				)
			end
			metricsByPos[pos] = extractSkillMetrics(skOut, sk.dpsKey, skLockedPrefer)
		end

		local skillChanges = json.array({ })
		local compactBase = (omitBaseSkills == true) and wsBaseline.isDefault
		for pos, sk in ipairs(wsSkills) do
			local m = metricsByPos[pos]
			local entry
			if compactBase then
				entry = {
					index = sk.index,
					newDps = m.dps,
					newAvgHit = m.avg,
					newSpeed = m.spd,
					newHitChance = m.hit,
					newCritChance = m.crit,
					newCritMulti = m.critMul,
					newManaCost = m.manaCost,
					newAoeMod = m.aoe,
				}
				if (m.ign or 0) ~= 0 then entry.newIgniteDps = m.ign end
				if (m.bld or 0) ~= 0 then entry.newBleedDps = m.bld end
				if (m.psn or 0) ~= 0 then entry.newPoisonDps = m.psn end
				if (m.dot or 0) ~= 0 then entry.newDotDps = m.dot end
			else
				entry = {
					index = sk.index,
					name = sk.name,
					isMain = sk.isMain,
					includeInFullDPS = sk.includeInFullDPS,
					baseDps = sk.baseDps,
					newDps = m.dps,
					baseAvgHit = sk.baseAvgHit,
					newAvgHit = m.avg,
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
				if (sk.baseIgniteDps or 0) ~= 0 then entry.baseIgniteDps = sk.baseIgniteDps end
				if (m.ign or 0) ~= 0 then entry.newIgniteDps = m.ign end
				if (sk.baseBleedDps or 0) ~= 0 then entry.baseBleedDps = sk.baseBleedDps end
				if (m.bld or 0) ~= 0 then entry.newBleedDps = m.bld end
				if (sk.basePoisonDps or 0) ~= 0 then entry.basePoisonDps = sk.basePoisonDps end
				if (m.psn or 0) ~= 0 then entry.newPoisonDps = m.psn end
				if (sk.baseDotDps or 0) ~= 0 then entry.baseDotDps = sk.baseDotDps end
				if (m.dot or 0) ~= 0 then entry.newDotDps = m.dot end
			end
			skillChanges[pos] = entry
		end

		local unequipOff = checkUnequipsOffhand(item, sname)
		local compEntry = {
			slot = sname,
			equippedItemId = eqId,
			equippedItemName = eqName,
			reqStr = slotReqStr,
			reqDex = slotReqDex,
			reqInt = slotReqInt,
			newStats = newStats,
			skills = skillChanges,
			unequipsOffhand = unequipOff or "",
		}
		if simNode then
			compEntry.simulatedSocket = true
		end
		if ignoreAttrReqs then
			compEntry.ignoreAttrReqs = true
		end
		if strSatisfiesReqs then
			compEntry.strSatisfiesReqs = true
		end
		if hasComputedReqs then
			compEntry.hasComputedReqs = true
		end
		if copiedAnoint then
			compEntry.copiedAnoint = copiedAnoint
		end
		if not wsBaseline.isDefault then
			compEntry.baseStats = wsBaseline.stats
		end
		if emptyDedupKey then
			emptySlotCache[emptyDedupKey] = compEntry
		end
		comparisons[#comparisons + 1] = compEntry
		end
	end

	return {
		ok = true,
		itemName = item.name or "",
		baseName = item.baseName or "",
		itemType = item.type or "",
		rarity = item.rarity or "",
		reqLevel = item.requirements and item.requirements.level or 0,
		reqStr = topReqStr,
		reqDex = topReqDex,
		reqInt = topReqInt,
		itemProps = extractItemSummary(item, potentialMode),
		comparisons = comparisons,
	}
end

local function getCachedBaseStats(outputBase, fields)
	ensureRevMetaCache()
	local fkey = ""
	if type(fields) == "table" and fields ~= json.null and #fields > 0 then
		fkey = tostring(#fields) .. ":" .. tostring(fields[1]) .. ":" .. tostring(fields[#fields])
	else
		fkey = "__ALL__"
	end
	if cachedBaseStatsFieldsKey == fkey and cachedBaseStatsResult ~= nil then
		return cachedBaseStatsResult
	end
	local bs = extractStatsForFields(outputBase, fields)
	local mainEnv = build.calcsTab and build.calcsTab.mainEnv
	B.stampSyntheticBaseFlags(bs, mainEnv and mainEnv.player and mainEnv.player.modDB)
	cachedBaseStatsFieldsKey = fkey
	cachedBaseStatsResult = bs
	return bs
end

methods.compare_item_raw = function(params)
	ensureBuildLoaded()
	local text = optStr(params and params.text)
	if not text then error("params.text (raw item text) is required", 0) end
	local fields = resolveCompareFields(params)
	local potentialMode = (params and params.potentialMode == true)
	local skipBaseStats = (params and params.skipBaseStats == true)
	local potentialText = optStr(params and params.potentialText)
	local expectedUsedRunes = params and params.expectedUsedRunes
	if expectedUsedRunes == json.null then expectedUsedRunes = nil end
	local pinnedRotationGroups = B.normalizeGroupIndexSet(params and params.pinnedRotationGroups)
	local calcFunc, outputBase = build.calcsTab:GetMiscCalculator()
	local calcs = build.calcsTab and build.calcsTab.calcs
	local usedFullDPS = (outputBase and outputBase.FullDPS ~= nil)
	local activeWeaponSet = getActiveWeaponSet()
	local baseStats = getCachedBaseStats(outputBase, fields)
	local baseSkills = getBaseSkillSnapshots(calcFunc, outputBase, activeWeaponSet)
	local getWeaponSetBaseline = makeWeaponSetBaselineGetter(
		activeWeaponSet, calcFunc, calcs, outputBase, baseStats, baseSkills, fields, usedFullDPS
	)
	local groups = (build.skillsTab and build.skillsTab.socketGroupList) or { }
	local explicitSlot = optStr(params.slot)
	local ok, resOrErr = pcall(
		compareSingleItem,
		text, explicitSlot, fields, calcFunc, calcs, usedFullDPS, activeWeaponSet, getWeaponSetBaseline, groups, potentialMode, pinnedRotationGroups, false
	)
	if ok and potentialText and not potentialMode then
		local actualRunes = resOrErr.itemProps and resOrErr.itemProps.runeCount
		local runesMatch = (expectedUsedRunes == nil)
			or (actualRunes == nil)
			or (actualRunes == json.null)
			or (tonumber(actualRunes) == tonumber(expectedUsedRunes))
		if runesMatch then
			local okPot, potRes = pcall(
				compareSingleItem,
				potentialText, explicitSlot, fields, calcFunc, calcs, usedFullDPS, activeWeaponSet, getWeaponSetBaseline, groups, true, pinnedRotationGroups, false
			)
			if okPot then
				resOrErr.potentialResult = potRes
			end
		end
	end
	wipeCalcGlobalCache()
	B.compareItemCount = (B.compareItemCount or 0) + 1
	if (B.compareItemCount % 16) == 0 then
		B.trimParseModCache(false)
	end
	if not ok then
		error(resOrErr, 0)
	end
	if not skipBaseStats then
		resOrErr.baseStats = baseStats
	end
	return resOrErr
end

methods.compare_batch_raw = function(params)
	ensureBuildLoaded()
	if not params or type(params.items) ~= "table" or params.items == json.null then
		error("params.items (array of raw item strings) is required", 0)
	end
	local fields = resolveCompareFields(params)
	local potentialMode = (params and params.potentialMode == true)
	local skipBaseStats = (params and params.skipBaseStats == true)
	local pinnedRotationGroups = B.normalizeGroupIndexSet(params and params.pinnedRotationGroups)
	local calcFunc, outputBase = build.calcsTab:GetMiscCalculator()
	local calcs = build.calcsTab and build.calcsTab.calcs
	local usedFullDPS = (outputBase and outputBase.FullDPS ~= nil)
	local activeWeaponSet = getActiveWeaponSet()
	local baseStats = getCachedBaseStats(outputBase, fields)
	local baseSkills = getBaseSkillSnapshots(calcFunc, outputBase, activeWeaponSet)
	local getWeaponSetBaseline = makeWeaponSetBaselineGetter(
		activeWeaponSet, calcFunc, calcs, outputBase, baseStats, baseSkills, fields, usedFullDPS
	)
	local groups = (build.skillsTab and build.skillsTab.socketGroupList) or { }
	local results = json.array({ })
	for i = 1, #params.items do
		local itemText = params.items[i]
		if type(itemText) ~= "string" or itemText == "" then
			results[i] = { ok = false, error = "empty or non-string item text" }
		else
			local ok, resOrErr = pcall(
				compareSingleItem,
				itemText, nil, fields, calcFunc, calcs, usedFullDPS, activeWeaponSet, getWeaponSetBaseline, groups, potentialMode, pinnedRotationGroups, true
			)
			if ok then
				results[i] = resOrErr
			else
				results[i] = { ok = false, error = tostring(resOrErr) }
			end
			if (i % 4) == 0 then
				wipeCalcGlobalCache()
			end
		end
	end
	wipeCalcGlobalCache()
	B.trimParseModCache(false)
	local out = {
		ok = true,
		baseSkills = serializeBaseSkillsWire(baseSkills),
		results = results,
	}
	if not skipBaseStats then
		out.baseStats = baseStats
	end
	return out
end

methods.equip_and_save = function(params)
	ensureBuildLoaded()
	local text = optStr(params and params.text)
	if not text then error("params.text is required", 0) end
	local savePath = optStr(params and params.path)
	if savePath and not savePath:lower():match("%.xml$") then
		error("params.path must end in .xml", 0)
	end
	local loadedTempMods = nil
	if B.buildHasCraftedItems() or text:find("Crafted:%s*true") or text:find("{ ", 1, true) then
		loadedTempMods = B.loadItemModsIfNeeded(B.AFFIX_POOL_MOD_KEYS)
	end
	local okFull, resOrErr = pcall(function()
		local item = new("Item"):Item(text)
		if not item.base then
			error("could not parse item text", 0)
		end
		local slotName = optStr(params and params.slot)
		if slotName then
			if not build.itemsTab.slots[slotName] then
				error("unknown slot: " .. tostring(slotName), 0)
			end
			if not build.itemsTab:IsItemValidForSlot(item, slotName) then
				error("item is not compatible with slot: " .. tostring(slotName), 0)
			end
		else
			local activeWeaponSet = getActiveWeaponSet()
			for _, slot in ipairs(build.itemsTab.orderedSlots) do
				local sname = slot.slotName
				local shown = isSlotActiveForWeaponSet(slot, activeWeaponSet)
				if shown and build.itemsTab:IsItemValidForSlot(item, sname) then
					slotName = sname
					break
				end
			end
		end
		local slotObj = slotName and build.itemsTab.slots[slotName] or nil
		if not slotName or not slotObj then
			error("invalid or incompatible slot: " .. tostring(slotName), 0)
		end
		if slotObj.nodeId ~= nil
			and not (build.spec and build.spec.allocNodes and build.spec.allocNodes[slotObj.nodeId] ~= nil)
		then
			error("Cannot equip into an unallocated Jewel socket — allocate a Jewel socket on your passive tree first", 0)
		end

		local prevXml = build:SaveDB("equip_rollback")
		local prevName = build.buildName or "equip_rollback"

		local okEquip, savedPathOrErr = pcall(function()
			build.itemsTab:AddItem(item, true)
			local sObj = build.itemsTab.slots[slotName]
			sObj:SetSelItemId(item.id)
			if item.type == "Flask" or item.type == "Charm" then
				sObj.active = true
				if build.itemsTab.activeItemSet and build.itemsTab.activeItemSet[slotName] then
					build.itemsTab.activeItemSet[slotName].active = true
				end
			end
			build.itemsTab:PopulateSlots()
			invalidateSkillBaseCache()
			refreshBuild()
			ensureCalcsOutputForSave()

			local xmlText = build:SaveDB("code")
			if type(xmlText) ~= "string" or #xmlText == 0 then
				error("SaveDB produced empty XML", 0)
			end
			if savePath then
				return atomicWriteFile(savePath, xmlText)
			end
			return nil
		end)

		if not okEquip then
			if type(prevXml) == "string" and #prevXml > 0 then
				pcall(methods.load_build_xml, { xml = prevXml, name = prevName })
			end
			error("equip_and_save failed and was rolled back: " .. tostring(savedPathOrErr), 0)
		end

		return {
			ok = true,
			slot = slotName,
			itemName = item.name or "",
			savedPath = savedPathOrErr,
		}
	end)
	if loadedTempMods then
		B.releaseTempItemMods(loadedTempMods)
	end
	if not okFull then
		error(resOrErr, 0)
	end
	return resOrErr
end

methods.import_character_json = function(params)
	ensureBuildLoaded()
	local charJson = optStr(params and params.charJson)
	if not charJson then error("params.charJson is required", 0) end
	local savePath = optStr(params and params.path)
	if savePath and not savePath:lower():match("%.xml$") then
		error("params.path must end in .xml", 0)
	end
	local dkjson = require("dkjson")
	local decoded, _, errParse = dkjson.decode(charJson)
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

	-- Keep data.itemMods.* materialized across BOTH rollback snapshot, ImportPassiveTreeAndJewels,
	-- ImportItemsAndSkills, AND final build:SaveDB("code") so crafted Prefix/Suffix modIds are
	-- never wiped to "None" or deleted on needsRecraft; release only AFTER SaveDB returns (or rollback completes).
	local loadedTempMods = nil
	if B.buildHasCraftedItems()
		or (type(charData.equipment) == "table" and #charData.equipment > 0)
		or (type(charData.jewels) == "table" and #charData.jewels > 0)
	then
		loadedTempMods = B.loadItemModsIfNeeded(nil)
	end

	-- Snapshot current build XML for rollback on partial import or save failure
	local okPrev, prevXml = pcall(build.SaveDB, build, "import_rollback")
	if not okPrev then
		if loadedTempMods then
			B.releaseTempItemMods(loadedTempMods)
		end
		error(prevXml, 0)
	end
	local prevName = build.buildName or "import_rollback"

	local okImport, savedPathOrErr = pcall(function()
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
			local okImp, impErr = pcall(importTab.ImportItemsAndSkills, importTab, charData)
			if not okImp then
				error(impErr, 0)
			end
		end

		invalidateSkillBaseCache()
		refreshBuild()
		ensureCalcsOutputForSave()

		local xmlText = build:SaveDB("code")
		if type(xmlText) ~= "string" or #xmlText == 0 then
			error("SaveDB produced empty XML", 0)
		end
		if savePath then
			return atomicWriteFile(savePath, xmlText)
		end
		return nil
	end)

	if not okImport then
		if type(prevXml) == "string" and #prevXml > 0 then
			pcall(methods.load_build_xml, { xml = prevXml, name = prevName })
		end
		if loadedTempMods then
			B.releaseTempItemMods(loadedTempMods)
		end
		error("character import failed and was rolled back: " .. tostring(savedPathOrErr), 0)
	end

	if loadedTempMods then
		B.releaseTempItemMods(loadedTempMods)
	else
		collectgarbage("collect")
		tryMallocTrim()
	end

	local savedPath = savedPathOrErr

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

local LEVERAGE_SLOTS = {
	"Weapon 1",
	"Weapon 2",
	"Weapon 1 Swap",
	"Weapon 2 Swap",
	"Weapon 1 Set 3",
	"Weapon 2 Set 3",
	"Body Armour",
	"Helmet",
	"Gloves",
	"Boots",
	"Amulet",
	"Ring 1",
	"Ring 2",
	"Ring 3",
	"Belt",
}

local function clampNum(v, lo, hi)
	if type(v) ~= "number" or v ~= v then
		return lo
	end
	if v < lo then return lo end
	if v > hi then return hi end
	return v
end

local function pickLeverageDps(out, lockedKey, lockedPreferMinion)
	if type(out) ~= "table" then
		return 0, lockedKey, lockedPreferMinion
	end
	if lockedKey then
		local prefer = lockedPreferMinion
		if prefer == nil then
			prefer = isMinionDominant(out)
		end
		return resolveDpsKey(out, lockedKey, prefer), lockedKey, prefer
	end
	local prefer = isMinionDominant(out)
	local fullTop = finitePosOrZero(out.FullDPS)
	if fullTop > 0 then
		return fullTop, "FullDPS", false
	end
	if type(out.Minion) == "table" then
		local fullMinion = finitePosOrZero(out.Minion.FullDPS)
		if fullMinion > 0 then
			return fullMinion, "FullDPS", true
		end
	end
	for _, k in ipairs(PRIMARY_OFFENCE_KEYS) do
		local v = resolveDpsKey(out, k, prefer)
		if v > 0 then
			return v, k, prefer
		end
	end
	return 0, nil, prefer
end

local function computeWorstMaxHitForLeverage(out)
	if not out then return 0 end
	local worst = nil
	for _, k in ipairs({
		"PhysicalMaximumHitTaken",
		"FireMaximumHitTaken",
		"ColdMaximumHitTaken",
		"LightningMaximumHitTaken",
		"ChaosMaximumHitTaken",
	}) do
		local v = finitePosOrZero(out[k])
		if v > 0 and (worst == nil or v < worst) then
			worst = v
		end
	end
	return worst or 0
end

local function computeSustainForLeverage(out)
	if not out then return 0 end
	local total = 0
	total = total + finitePosOrZero(out.LifeRegenRecovery)
	total = total + finitePosOrZero(out.LifeLeechRateTotal)
	total = total + finitePosOrZero(out.LifeOnHitRate)
	total = total + finitePosOrZero(out.EnergyShieldRegenRecovery)
	total = total + finitePosOrZero(out.EnergyShieldRecharge) * 0.45
	total = total + finitePosOrZero(out.ManaRegenRecovery) * 0.5
	total = total + finitePosOrZero(out.ManaLeechRateTotal) * 0.5
	total = total + finitePosOrZero(out.ManaOnHitRate) * 0.5
	return total
end

local function buildEncounterBench()
	local charLevel = clampNum(math.floor(tonumber(build and build.characterLevel) or 1), 1, 100)
	local mapLevel = clampNum(charLevel, 1, 82)
	local bossLevel = math.max(mapLevel, math.min(82, charLevel + 2))
	local pinnacleLevel = 82

	local lifeTbl = data and data.monsterLifeTable or { }
	local dmgTbl = data and data.monsterDamageTable or { }
	local armTbl = data and data.monsterArmourTable or { }
	local poiseTbl = data and data.monsterPoiseThresholdTable or { }
	local ailTbl = data and data.monsterAilmentThresholdTable or { }
	local misc = data and data.misc or { }

	-- PoB 2 stores data.misc.*DPSMult divided by 4.40 (4 damage types + 0.4 chaos; see
	-- Modules/Data.lua enemyIsBossTooltip). Reconstruct single-type total hit scale cleanly.
	local normalRaw = tonumber(misc.normalEnemyDPSMult) or (1 / 4.40)
	local stdBossRaw = tonumber(misc.stdBossDPSMult) or (4 / 4.40)
	local pinnacleRaw = tonumber(misc.pinnacleBossDPSMult) or (8 / 4.40)
	local typeSplit = (normalRaw > 0 and normalRaw < 0.5) and (1.0 / normalRaw) or 1.0
	local normalTotal = normalRaw * typeSplit
	local stdBossTotal = stdBossRaw * typeSplit
	local pinnacleTotal = pinnacleRaw * typeSplit

	local mapDmgBase = tonumber(dmgTbl[mapLevel]) or 100
	local bossDmgBase = tonumber(dmgTbl[bossLevel]) or mapDmgBase
	local pinnacleDmgBase = tonumber(dmgTbl[pinnacleLevel]) or bossDmgBase

	return {
		char_level = charLevel,
		map_level = mapLevel,
		boss_level = bossLevel,
		pinnacle_level = pinnacleLevel,
		map_mob_hp = tonumber(lifeTbl[mapLevel]) or 1000,
		map_hit_dmg = mapDmgBase * 1.5 * normalTotal,
		map_mob_armour = tonumber(armTbl[mapLevel]) or 0,
		boss_slam_dmg = bossDmgBase * 1.5 * stdBossTotal * 2.5,
		pinnacle_slam_dmg = pinnacleDmgBase * 1.5 * pinnacleTotal * 2.0,
		boss_armour = tonumber(armTbl[bossLevel]) or 0,
		boss_poise_thresh = (tonumber(poiseTbl[bossLevel]) or 1000) * 6.0,
		map_ailment_thresh = tonumber(ailTbl[mapLevel]) or 1000,
	}
end

local function computeSlotLeverage()
	local leverage = { }
	local t0 = os.clock()
	local calcs = build.calcsTab and build.calcsTab.calcs
	local outputBase = build.calcsTab and build.calcsTab.mainOutput
	if not outputBase or not build.itemsTab or not build.itemsTab.slots then
		return leverage
	end

	local activeWeaponSet = getActiveWeaponSet()
	local function makeLeverageBaselineFromOutput(out)
		local baseDps, dpsKey, dpsPreferMinion = pickLeverageDps(out)
		local rawBaseEhp = tonumber(out.TotalEHP) or 0
		local baseEhpInf = (rawBaseEhp == math.huge or rawBaseEhp >= 1e14)
		local baseEhp = baseEhpInf and 0 or finitePosOrZero(rawBaseEhp)
		return {
			baseDps = baseDps,
			dpsKey = dpsKey,
			dpsPreferMinion = dpsPreferMinion,
			baseEhpInf = baseEhpInf,
			baseEhp = baseEhp,
			baseMaxHit = computeWorstMaxHitForLeverage(out),
			baseSustain = computeSustainForLeverage(out),
			usedFullDPS = (dpsKey == "FullDPS" and dpsPreferMinion == false),
		}
	end

	local defaultBaseline = makeLeverageBaselineFromOutput(outputBase)
	local wsBaselineCache = { }
	local function getWeaponSetBaseline(ws)
		if ws == nil or ws == activeWeaponSet then
			return defaultBaseline
		end
		if wsBaselineCache[ws] then
			return wsBaselineCache[ws]
		end
		local wsOut = computeWeaponSetOutput(calcs, nil, ws, defaultBaseline.usedFullDPS)
		local entry = wsOut and makeLeverageBaselineFromOutput(wsOut) or defaultBaseline
		wsBaselineCache[ws] = entry
		return entry
	end

	-- Guard: compute Leave-One-Out sensitivity using PoB's non-mutating override
	-- (`{ repSlotName = sname, repItem = nil }`) + cached base ModDBs, wrapped in pcall
	-- so build state can NEVER corrupt and total cost stays fast once per build load.
	local timeBudgetSec = 0.60

	for _, sname in ipairs(LEVERAGE_SLOTS) do
		if (os.clock() - t0) > timeBudgetSec then
			break
		end
		local slotObj = build.itemsTab.slots[sname]
		local shown = isSlotActiveForWeaponSet(slotObj, activeWeaponSet)
		local itemId = slotObj and slotObj.selItemId or 0
		if shown and itemId ~= 0 and build.itemsTab.items[itemId] then
			local wsBase = getWeaponSetBaseline(slotObj.weaponSet)
			local unOut = nil
			local okProbe = pcall(function()
				if calcs then
					local override = {
						repSlotName = sname,
						repItem = nil,
						weaponSet = slotObj.weaponSet or activeWeaponSet,
					}
					local eqItem = build.itemsTab.items[itemId]
					local slotEnv, cp, ce, cm = A.initEnvForSlotSwap(calcs, sname, nil, eqItem, override)
					if slotEnv then
						slotEnv.triggerSourceCache = { }
						local okPerf = runPerformCapturingPreOffence(calcs, slotEnv, false)
						if okPerf and slotEnv.player and slotEnv.player.output then
							unOut = slotEnv.player.output
							if wsBase.usedFullDPS then
								local directSafe = checkEnvSafeForDirectOffence(slotEnv, calcs, nil)
								local fastCombined = tryComputeFullDPSFast(
									calcs, slotEnv, unOut, nil, directSafe, { }, nil
								)
								if fastCombined ~= nil then
									unOut.FullDPS = fastCombined
								else
									B.restoreMutableBaseDB(cp, ce, B.cachedBaseMutableSnap)
									local okFull, fullDPS = pcall(calcs.calcFullDPS, build, "CALCULATOR", override, {
										cachedPlayerDB = cp,
										cachedEnemyDB = ce,
										cachedMinionDB = cm,
										env = nil,
										triggerSourceCache = slotEnv.triggerSourceCache,
									})
									if okFull and fullDPS and type(fullDPS.combinedDPS) == "number" then
										unOut.FullDPS = fullDPS.combinedDPS
									else
										unOut = nil
									end
								end
							end
						end
					end
				end
			end)

			if okProbe and unOut then
				local unDps
				if wsBase.dpsKey then
					unDps = pickLeverageDps(unOut, wsBase.dpsKey, wsBase.dpsPreferMinion)
				else
					unDps = pickLeverageDps(unOut)
				end
				local rawUnEhp = tonumber(unOut.TotalEHP) or 0
				local unEhpInf = (rawUnEhp == math.huge or rawUnEhp >= 1e14)
				local unEhp = unEhpInf and 0 or finitePosOrZero(rawUnEhp)
				local unMaxHit = computeWorstMaxHitForLeverage(unOut)
				local unSustain = computeSustainForLeverage(unOut)

				local dpsShare = (wsBase.baseDps > 0) and clampNum(1.0 - (unDps / wsBase.baseDps), 0.05, 1.0) or 0.05
				local ehpShare
				if wsBase.baseEhpInf then
					ehpShare = unEhpInf and 0.15 or 1.0
				elseif unEhpInf then
					-- Unequipping turned finite EHP infinite (removing a drawback item): do not invert to 1.0!
					ehpShare = 0.05
				elseif wsBase.baseEhp > 0 then
					ehpShare = clampNum(1.0 - (unEhp / wsBase.baseEhp), 0.05, 1.0)
				else
					ehpShare = 0.05
				end
				local maxHitShare = (wsBase.baseMaxHit > 0) and clampNum(1.0 - (unMaxHit / wsBase.baseMaxHit), 0.05, 1.0) or 0.05
				local sustainShare = (wsBase.baseSustain > 0) and clampNum(1.0 - (unSustain / wsBase.baseSustain), 0.05, 1.0) or 0.05

				leverage[sname] = {
					dps_share = dpsShare,
					ehp_share = ehpShare,
					max_hit_share = maxHitShare,
					sustain_share = sustainShare,
				}
			end
		end
	end

	return leverage
end

B.LIVE_SKILL_TYPE_NAMES = {
	"Warcry", "Banner", "Slam", "Hex", "Mark", "AppliesCurse", "IsBlasphemy",
	"Meta", "Invocation", "Triggered", "Triggers", "TriggersOtherSkill", "Triggerable", "InbuiltTrigger",
	"Herald", "Aura", "Persistent", "Guard", "Buff", "HasReservation",
	"SummonsTotem", "SummonsAttackTotem", "CreatesMinion", "Minion", "Offering", "CommandsMinions",
	"CreatesSkeletonMinion", "CreatesUndeadMinion", "CreatesDemonMinion", "CreatesCompanion", "Companion", "CommandableMinion",
	"Travel", "Blink", "DodgeReplacement", "Movement",
	"Wall", "IceCrystal", "CreatesFissure", "CreatesGroundEffect", "CreatesGroundRune", "CreatesGasCloud",
	"CreatesBuriedBlades", "BuriedBlade", "IceFragment", "Hazard", "Detonator", "DetonatesAfterTime",
	"EmpowersOtherSkill", "ModifiesNextSkill",
	"GeneratesCharges", "ConsumesCharges", "RequiresCharges",
	"SkillConsumesPowerChargesOnUse", "SkillConsumesFrenzyChargesOnUse", "SkillConsumesEnduranceChargesOnUse",
	"ConsumesFullyBrokenArmour", "NonDamageArmourBreak",
	"SkillConsumesFreeze", "SkillConsumesIgnite", "SkillConsumesShock", "SkillConsumesBleeding", "SkillConsumesPoison",
	"SkillConsumesParried", "SkillConsumesDazed", "AppliesParried", "AppliesCoating", "ConsumesCoating",
	"GeneratesInfusion", "ConsumesInfusion", "GeneratesRemnants",
	"EntersReadiedStance", "ReadiedSkill", "RequiresReadiedStance", "ReadiedStance",
	"ComboStacking", "IsTempestBell", "SupportedByComboFinisher",
	"GeneratesEnergy", "CanGainGlory", "ConsumesRage",
	"TargetsDestructibleCorpses", "InteractsWithElementalGround",
	"Attack", "Spell", "Projectile", "Area", "Melee", "Strike", "Duration", "Channel",
	"Grenade", "ThrowsTrap", "Shapeshift", "Bear", "Wolf", "Wyvern",
	"DamageOverTime", "CausesBurning", "ChillingArea", "NonHitChill", "ElementalStatus",
	"ShieldSkill", "RequiresBuckler", "CrossbowSkill", "Bow", "Spear", "Vaal", "Retaliation",
	"Physical", "Fire", "Cold", "Lightning", "Chaos",
}

B.round2 = function(v)
	if type(v) ~= "number" or v ~= v or v == math.huge or v == -math.huge then
		return 0
	end
	return math.floor(v * 100 + 0.5) / 100
end

B.round3 = function(v)
	if type(v) ~= "number" or v ~= v or v == math.huge or v == -math.huge then
		return 0
	end
	return math.floor(v * 1000 + 0.5) / 1000
end

B.resolveGroupWeaponSetCode = function(grp)
	if type(grp) ~= "table" then
		return 0
	end
	if type(grp.weaponSet) == "number" then
		if grp.weaponSet == 1 or grp.weaponSet == 2 then
			return grp.weaponSet
		end
		return 0
	end
	local s1 = (grp.set1 ~= false)
	local s2 = (grp.set2 ~= false)
	if s1 and not s2 then
		return 1
	elseif s2 and not s1 then
		return 2
	elseif type(grp.slot) == "string" then
		if grp.slot:match("Swap$") or grp.slot:match("Set 2$") then
			return 2
		elseif grp.slot == "Weapon 1" or grp.slot == "Weapon 2" then
			return 1
		end
	end
	return 0
end

B.sumHitDamageTypes = function(tbl)
	if type(tbl) ~= "table" then
		return 0, 0, 0, 0, 0
	end
	local p = finitePosOrZero(tbl.PhysicalHitAverage)
	local f = finitePosOrZero(tbl.FireHitAverage)
	local c = finitePosOrZero(tbl.ColdHitAverage)
	local l = finitePosOrZero(tbl.LightningHitAverage)
	local ch = finitePosOrZero(tbl.ChaosHitAverage)
	if (p + f + c + l + ch) <= 0 then
		p = (finitePosOrZero(tbl.PhysicalMin) + finitePosOrZero(tbl.PhysicalMax)) * 0.5
		f = (finitePosOrZero(tbl.FireMin) + finitePosOrZero(tbl.FireMax)) * 0.5
		c = (finitePosOrZero(tbl.ColdMin) + finitePosOrZero(tbl.ColdMax)) * 0.5
		l = (finitePosOrZero(tbl.LightningMin) + finitePosOrZero(tbl.LightningMax)) * 0.5
		ch = (finitePosOrZero(tbl.ChaosMin) + finitePosOrZero(tbl.ChaosMax)) * 0.5
	end
	return p, f, c, l, ch
end

B.extractDamageShares = function(out, skillTypes)
	local p, f, c, l, ch = 0, 0, 0, 0, 0
	if type(out) == "table" then
		p, f, c, l, ch = B.sumHitDamageTypes(out)
		if (p + f + c + l + ch) <= 0 then
			if type(out.MainHand) == "table" then
				local mp, mf, mc, ml, mch = B.sumHitDamageTypes(out.MainHand)
				p, f, c, l, ch = p + mp, f + mf, c + mc, l + ml, ch + mch
			end
			if type(out.OffHand) == "table" then
				local op, of, oc, ol, och = B.sumHitDamageTypes(out.OffHand)
				p, f, c, l, ch = p + op, f + of, c + oc, l + ol, ch + och
			end
		end
		-- Blend DoT contributions when hit damage is negligible
		if (p + f + c + l + ch) <= 0 then
			p = p + finitePosOrZero(out.BleedDPS) + finitePosOrZero(out.PhysicalDot)
			f = f + finitePosOrZero(out.IgniteDPS) + finitePosOrZero(out.FireDot) + finitePosOrZero(out.BurningGroundDPS)
			c = c + finitePosOrZero(out.ColdDot)
			l = l + finitePosOrZero(out.LightningDot)
			ch = ch + finitePosOrZero(out.PoisonDPS) + finitePosOrZero(out.ChaosDot) + finitePosOrZero(out.DecayDPS) + finitePosOrZero(out.CausticGroundDPS)
		end
	end
	local total = p + f + c + l + ch
	if total <= 0 and type(skillTypes) == "table" and SkillType then
		if SkillType.Physical and skillTypes[SkillType.Physical] then p = 1 end
		if SkillType.Fire and skillTypes[SkillType.Fire] then f = 1 end
		if SkillType.Cold and skillTypes[SkillType.Cold] then c = 1 end
		if SkillType.Lightning and skillTypes[SkillType.Lightning] then l = 1 end
		if SkillType.Chaos and skillTypes[SkillType.Chaos] then ch = 1 end
		total = p + f + c + l + ch
	end
	if total > 0 then
		return {
			phys = B.round3(p / total),
			fire = B.round3(f / total),
			cold = B.round3(c / total),
			lightning = B.round3(l / total),
			chaos = B.round3(ch / total),
		}
	end
	return { phys = 0, fire = 0, cold = 0, lightning = 0, chaos = 0 }
end

B.extractAilmentStat = function(out, ailmentName)
	if type(out) ~= "table" then
		return 0
	end
	local direct = finitePosOrZero(out[ailmentName .. "Chance"])
	if direct > 0 then
		return direct
	end
	local perHit = finitePosOrZero(out[ailmentName .. "ChancePerHit"])
	if perHit > 0 then
		return perHit
	end
	local onHit = finitePosOrZero(out[ailmentName .. "ChanceOnHit"])
	local onCrit = finitePosOrZero(out[ailmentName .. "ChanceOnCrit"])
	if onHit > 0 or onCrit > 0 then
		local cc = clampNum(tonumber(out.CritChance) or 0, 0, 100) / 100
		return onHit * (1 - cc) + onCrit * cc
	end
	return 0
end

B.extractLiveSkills = function()
	local liveSkills = json.array({ })
	local mainEnv = build and build.calcsTab and build.calcsTab.mainEnv
	local groups = (build and build.skillsTab and build.skillsTab.socketGroupList) or { }
	local calcs = build and build.calcsTab and build.calcsTab.calcs
	local mainOut = build and build.calcsTab and build.calcsTab.mainOutput

	local groupIndexMap = { }
	for gi, grp in ipairs(groups) do
		groupIndexMap[grp] = gi
	end

	-- Gather activeSkill list from mainEnv (safely falling back to displaySkillList when mainEnv isn't built yet)
	local sourceSkills = { }
	local seenGroups = { }
	local seenSkillKeys = { }
	if type(mainEnv) == "table" and mainEnv.player and type(mainEnv.player.activeSkillList) == "table" then
		for _, as in ipairs(mainEnv.player.activeSkillList) do
			if type(as) == "table" and as.activeEffect and as.activeEffect.grantedEffect then
				sourceSkills[#sourceSkills + 1] = as
				if as.socketGroup then
					seenGroups[as.socketGroup] = true
				end
			end
		end
	end
	-- Also include enabled Weapon Set 2 (or non-active) skills from socketGroupList.displaySkillList
	for _, grp in ipairs(groups) do
		if grp.enabled ~= false and not seenGroups[grp] and type(grp.displaySkillList) == "table" then
			for _, as in ipairs(grp.displaySkillList) do
				if type(as) == "table" and as.activeEffect and as.activeEffect.grantedEffect then
					sourceSkills[#sourceSkills + 1] = as
				end
			end
		end
	end
	if #sourceSkills == 0 then
		return liveSkills
	end

	-- Index Meta/Trigger skills per socketGroup so we can resolve triggeredBy even for displaySkillList entries
	local groupMetaName = { }
	for _, as in ipairs(sourceSkills) do
		local grp = as.socketGroup
		local st = as.skillTypes
		if grp and st and SkillType then
			if (SkillType.Meta and st[SkillType.Meta])
				or (SkillType.Invocation and st[SkillType.Invocation])
				or (SkillType.IsBlasphemy and st[SkillType.IsBlasphemy])
			then
				local ge = as.activeEffect.grantedEffect
				local gname = (calcs and calcs.getActiveSkillDisplayName and pcall(calcs.getActiveSkillDisplayName, as) and calcs.getActiveSkillDisplayName(as))
					or (ge and ge.name) or ""
				if gname ~= "" and not groupMetaName[grp] then
					groupMetaName[grp] = gname
				end
			end
		end
	end

	-- Build ONE fresh isolated CALCULATOR env (NEVER reuse cachedTemplateEnvByWS!) so
	-- lightweight directOffence (~0.15ms/skill) for non-main skills cannot pollute the
	-- shared compare template env. Capture t0 AFTER env init/perform so cold setup does
	-- not exhaust the per-skill 25ms budget.
	local evalEnv = nil
	local evalSkillByKey = { }
	if calcs and mainEnv and mainEnv.player then
		local activeWS = getActiveWeaponSet()
		local specEnv = getBaseDBSpecEnv()
		local okInit, eFull, cp, ce, cm = pcall(calcs.initEnv, build, "CALCULATOR", { weaponSet = activeWS }, specEnv)
		if okInit and eFull and eFull.player then
			if not specEnv then
				storeBaseDBCache(cp, ce, cm)
			end
			eFull.triggerSourceCache = { }
			local okPerf = runPerformCapturingPreOffence(calcs, eFull, true)
			if okPerf and eFull._bridgePreOffOut then
				evalEnv = eFull
				for _, eas in ipairs(eFull.player.activeSkillList or { }) do
					local ege = eas.activeEffect and eas.activeEffect.grantedEffect
					local ek = tostring(groupIndexMap[eas.socketGroup] or 0) .. ":" .. tostring(ege and ege.id or "") .. ":" .. tostring(eas.activeEffect and eas.activeEffect.srcInstance or "")
					evalSkillByKey[ek] = eas
				end
			end
		end
	end

	local mainSkillObj = mainEnv and mainEnv.player and mainEnv.player.mainSkill or nil
	local mainGroupIdx = build and build.mainSocketGroup or 0
	local t0 = os.clock()

	for _, as in ipairs(sourceSkills) do
		local ae = as.activeEffect
		local ge = ae and ae.grantedEffect
		local srcInst = ae and ae.srcInstance
		if ge and (not srcInst or srcInst.enabled ~= false) then
			local grp = as.socketGroup
			local gIdx = grp and groupIndexMap[grp] or 0
			local dedupKey = tostring(gIdx) .. ":" .. tostring(ge.id or ge.name or "") .. ":" .. tostring(srcInst or "")
			if not seenSkillKeys[dedupKey] then
				seenSkillKeys[dedupKey] = true

				local displayName = ge.name or ""
				if calcs and calcs.getActiveSkillDisplayName then
					local okN, dn = pcall(calcs.getActiveSkillDisplayName, as)
					if okN and type(dn) == "string" and dn ~= "" then
						displayName = dn
					end
				end
				if displayName == "" and ae.gemData and ae.gemData.name then
					displayName = ae.gemData.name
				end

				local gemId = (srcInst and srcInst.gemId)
					or (ae.gemData and ae.gemData.id)
					or ge.id
					or ""

				local wsCode = B.resolveGroupWeaponSetCode(grp)
				local incFull = (grp and grp.includeInFullDPS == true) or false
				local fullCount = 1
				if calcs and calcs.getActiveSkillCount then
					local okC, cnt = pcall(calcs.getActiveSkillCount, as)
					if okC and type(cnt) == "number" and cnt > 0 then
						fullCount = cnt
					end
				elseif srcInst and type(srcInst.count) == "number" and srcInst.count > 0 then
					fullCount = srcInst.count
				end

				local isMain = (as == mainSkillObj) or (gIdx > 0 and gIdx == mainGroupIdx and as == (grp and grp.displaySkillList and grp.displaySkillList[grp.mainActiveSkill or 1]))

				-- Active PoE 2 engine SkillTypes (canonical names)
				local skillTypesArr = json.array({ })
				local st = as.skillTypes
				if type(st) == "table" and SkillType then
					for _, stName in ipairs(B.LIVE_SKILL_TYPE_NAMES) do
						local code = SkillType[stName]
						if code and st[code] then
							skillTypesArr[#skillTypesArr + 1] = stName
						end
					end
				end

				-- Actually supporting gems (verified via supportEffect.isSupporting[srcInstance] == true!)
				local linkedSupports = json.array({ })
				local seenSup = { }
				local function addSupportName(supEff)
					if type(supEff) ~= "table" then return end
					local sge = supEff.grantedEffect
					if not sge or not sge.support or sge.hidden then return end
					local sname = (supEff.gemData and supEff.gemData.name) or sge.name or ""
					if sname ~= "" and not seenSup[sname] then
						seenSup[sname] = true
						linkedSupports[#linkedSupports + 1] = sname
					end
				end
				if srcInst and type(as.supportList) == "table" then
					for _, supEff in ipairs(as.supportList) do
						if type(supEff.isSupporting) == "table" and supEff.isSupporting[srcInst] == true then
							addSupportName(supEff)
						end
					end
				end
				if #linkedSupports == 0 and type(as.effectList) == "table" then
					for ei = 2, #as.effectList do
						addSupportName(as.effectList[ei])
					end
				end

				-- Triggered-by resolution (exact as.triggeredBy, plus same-group Meta/Trigger check)
				local triggeredBy = json.null
				if type(as.triggeredBy) == "table" then
					local tb = as.triggeredBy
					local tbName = (tb.gemData and tb.gemData.name) or (tb.grantedEffect and tb.grantedEffect.name)
					if type(tbName) == "string" and tbName ~= "" then
						triggeredBy = tbName
					end
				elseif grp and groupMetaName[grp] and groupMetaName[grp] ~= displayName then
					local isTrig = (st and SkillType and SkillType.Triggered and st[SkillType.Triggered])
						or (as.skillData and as.skillData.triggered)
						or (srcInst and srcInst.triggered)
					if isTrig then
						triggeredBy = groupMetaName[grp]
					end
				end

				-- Compute live offence/ailment/damageShare stats for this skill
				local skOut = nil
				if isMain and type(mainOut) == "table" then
					skOut = mainOut
				elseif evalEnv and (os.clock() - t0) < 0.025 then
					local eas = evalSkillByKey[dedupKey]
					if eas then
						if eas == evalEnv.player.mainSkill then
							skOut = evalEnv.player.output
						elseif isSkillStatSafeForDirectOffence(eas, calcs) then
							skOut = runDirectOffence(calcs, evalEnv, eas, true)
						end
					end
				end

				local preferMinion = skOut and isMinionDominant(skOut) or false
				local effOut = (preferMinion and skOut and type(skOut.Minion) == "table") and skOut.Minion or skOut
				local dpsVal = 0
				if skOut then
					dpsVal = pickPrimaryDps(skOut)
				end
				local dotDps = effOut and finitePosOrZero(effOut.TotalDotDPS) or 0
				local avgDmg = effOut and finitePosOrZero(effOut.AverageDamage) or 0

				local armourBreak = effOut and finitePosOrZero(effOut.ArmourBreakPerHit) or 0
				if armourBreak <= 0 and as.skillModList and calcLib and calcLib.val then
					local okAB, abv = pcall(calcLib.val, as.skillModList, "ArmourBreakPerHit", as.skillCfg)
					if okAB and type(abv) == "number" and abv > 0 then
						armourBreak = abv
					end
				end

				local shockChance = B.extractAilmentStat(effOut, "Shock")
				local igniteChance = B.extractAilmentStat(effOut, "Ignite")
				local bleedChance = B.extractAilmentStat(effOut, "Bleed")
				local poisonChance = B.extractAilmentStat(effOut, "Poison")
				local freezeBuildup = 0
				if type(effOut) == "table" then
					freezeBuildup = finitePosOrZero(effOut.FreezeBuildupAvg)
					if freezeBuildup <= 0 then
						freezeBuildup = B.extractAilmentStat(effOut, "Freeze")
					end
				end

				local geLevel = (ae.grantedEffectLevel) or (ge.levels and ge.levels[ae.level or 1])
				local cooldown = effOut and finitePosOrZero(effOut.Cooldown) or 0
				if cooldown <= 0 then
					cooldown = finitePosOrZero((as.skillData and as.skillData.cooldown) or (geLevel and geLevel.cooldown))
				end
				local castTime = effOut and finitePosOrZero(effOut.Time) or 0
				if castTime <= 0 and effOut and finitePosOrZero(effOut.Speed) > 0 then
					castTime = 1.0 / effOut.Speed
				end
				if castTime <= 0 then
					castTime = finitePosOrZero(ge.castTime)
				end

				local spiritCost = 0
				if geLevel and type(geLevel.spiritReservationFlat) == "number" and geLevel.spiritReservationFlat > 0 then
					spiritCost = spiritCost + geLevel.spiritReservationFlat
				end
				if type(as.effectList) == "table" then
					for ei = 2, #as.effectList do
						local se = as.effectList[ei]
						local sge = se and se.grantedEffect
						local slvl = sge and sge.levels and sge.levels[se.level or 1]
						if slvl and type(slvl.spiritReservationFlat) == "number" and slvl.spiritReservationFlat > 0 then
							spiritCost = spiritCost + slvl.spiritReservationFlat
						end
					end
				end

				local damageShares = B.extractDamageShares(effOut, st)

				liveSkills[#liveSkills + 1] = {
					name = displayName,
					gemId = gemId,
					socketGroupIndex = gIdx,
					weaponSet = wsCode,
					includeInFullDPS = incFull,
					fullDpsCount = fullCount,
					isMain = isMain,
					skillTypes = skillTypesArr,
					linkedSupports = linkedSupports,
					triggeredBy = triggeredBy,
					armourBreak = B.round2(armourBreak),
					shockChance = B.round2(shockChance),
					freezeBuildup = B.round2(freezeBuildup),
					igniteChance = B.round2(igniteChance),
					bleedChance = B.round2(bleedChance),
					poisonChance = B.round2(poisonChance),
					dps = B.round2(dpsVal),
					dotDps = B.round2(dotDps),
					averageDamage = B.round2(avgDmg),
					cooldown = B.round3(cooldown),
					castTime = B.round3(castTime),
					spiritCost = B.round2(spiritCost),
					damageShares = damageShares,
				}
			end
		end
	end

	wipeCalcGlobalCache()
	return liveSkills
end

B.computeStatSensitivities = function()
	local results = json.array({ })
	local calcs = build and build.calcsTab and build.calcsTab.calcs
	if not calcs or not modLib or not modLib.createMod then
		return results
	end
	local activeWeaponSet = getActiveWeaponSet()
	local specEnv = getBaseDBSpecEnv()
	-- Allocate an isolated probeEnv (NEVER reuse cachedTemplateEnvByWS!) so defence/offence
	-- hooks, ModDB overlays, and +1 skill level probes cannot pollute compare_item_raw's
	-- accelerated template environment.
	local okInit, probeEnv, cp, ce, cm = pcall(calcs.initEnv, build, "CALCULATOR", { weaponSet = activeWeaponSet }, specEnv)
	if not okInit or not probeEnv or not probeEnv.player then
		return results
	end
	if not specEnv then
		storeBaseDBCache(cp, ce, cm)
	end
	probeEnv.triggerSourceCache = { }

	local preMainSkill = probeEnv.player.mainSkill
	local origBaseParent = preMainSkill and preMainSkill.baseSkillModList and preMainSkill.baseSkillModList.parent or nil
	local origSkillModList = preMainSkill and preMainSkill.skillModList or nil

	B.probeCaptureDefEnv = probeEnv
	B.probePreDefModDB = nil
	B.probePreDefConds = nil
	B.probePreDefOut = nil

	local okBase = runPerformCapturingPreOffence(calcs, probeEnv, false)
	local preDefModDB = B.probePreDefModDB
	local preDefConds = B.probePreDefConds
	local preDefOut = B.probePreDefOut
	B.probeCaptureDefEnv = nil
	B.probePreDefModDB = nil
	B.probePreDefConds = nil
	B.probePreDefOut = nil

	if not okBase or not preDefModDB or not preDefOut or not probeEnv.player.output then
		if preDefModDB then
			probeEnv.player.modDB = preDefModDB
			probeEnv.modDB = preDefModDB
		end
		if preMainSkill and preMainSkill.baseSkillModList then
			preMainSkill.baseSkillModList.parent = origBaseParent or preDefModDB
			preMainSkill.skillModList = origSkillModList
		end
		return results
	end

	local baseOut = probeEnv.player.output
	local basePostDefModDB = probeEnv.player.modDB
	local basePreOffOut = probeEnv._bridgePreOffOut
	local mainSkill = probeEnv.player.mainSkill
	local baseDps, dpsKey, dpsPreferMinion = pickLeverageDps(baseOut)
	local rawBaseEhp = tonumber(baseOut.TotalEHP) or 0
	local baseEhpInf = (rawBaseEhp == math.huge or rawBaseEhp >= 1e14)
	local baseEhp = baseEhpInf and 0 or finitePosOrZero(rawBaseEhp)
	local baseMaxHit = computeWorstMaxHitForLeverage(baseOut)
	local baseHasBlock = (finitePosOrZero(baseOut.BlockChance) > 0) or (finitePosOrZero(baseOut.ShieldBlockChance) > 0)
	if mainSkill and mainSkill ~= preMainSkill then
		origBaseParent = preDefModDB
		origSkillModList = mainSkill.skillModList
	end

	local function pctGain(newV, oldV)
		if oldV <= 0 or newV ~= newV or newV == math.huge then
			return 0
		end
		return B.round2(((newV - oldV) / oldV) * 100.0)
	end

	local function computeDpsPct(out)
		if not out or baseDps <= 0 then
			return 0
		end
		local newDps = dpsKey and pickLeverageDps(out, dpsKey, dpsPreferMinion) or pickLeverageDps(out)
		return pctGain(newDps, baseDps)
	end

	local function computeEhpPct(out)
		if not out or baseEhpInf or baseEhp <= 0 then
			return 0
		end
		local rawNew = tonumber(out.TotalEHP) or 0
		if rawNew == math.huge or rawNew >= 1e14 then
			return 100.0
		end
		return pctGain(finitePosOrZero(rawNew), baseEhp)
	end

	local overlayDB = new("ModDB"):ModDB(preDefModDB)
	overlayDB.actor = probeEnv.player
	local probeOutBuf = { }
	local pooledSkillML = (mainSkill and mainSkill.baseSkillModList) and new("ModList"):ModList(mainSkill.baseSkillModList) or nil

	local function resetPooledSkillML()
		if mainSkill and mainSkill.baseSkillModList and pooledSkillML then
			mainSkill.baseSkillModList.parent = overlayDB
			for i = #pooledSkillML, 1, -1 do
				pooledSkillML[i] = nil
			end
			if pooledSkillML.conditions then tableClear(pooledSkillML.conditions) end
			if pooledSkillML.multipliers then tableClear(pooledSkillML.multipliers) end
			pooledSkillML.parent = mainSkill.baseSkillModList
			mainSkill.skillModList = pooledSkillML
		end
	end

	local function runDefAndOffProbe(mods, runOff)
		tableClear(overlayDB.mods)
		tableClear(overlayDB.conditions)
		tableClear(overlayDB.multipliers)
		overlayDB.parent = preDefModDB
		for k, v in pairs(preDefConds) do overlayDB.conditions[k] = v end
		for _, m in ipairs(mods) do overlayDB:AddMod(m) end

		tableClear(probeOutBuf)
		for k, v in pairs(preDefOut) do probeOutBuf[k] = v end

		probeEnv.player.modDB = overlayDB
		probeEnv.modDB = overlayDB
		probeEnv.player.output = probeOutBuf
		resetPooledSkillML()

		local okD = pcall(calcs.defence, probeEnv, probeEnv.player)
		if not okD then
			return 0, 0, 0
		end
		if type(calcs.buildDefenceEstimations) == "function" then
			local okE = pcall(calcs.buildDefenceEstimations, probeEnv, probeEnv.player)
			if not okE then
				return 0, 0, 0
			end
		end
		local ehpPct = computeEhpPct(probeOutBuf)
		local maxHitPct = pctGain(computeWorstMaxHitForLeverage(probeOutBuf), baseMaxHit)
		local dpsPct = 0
		if runOff and mainSkill and not dpsPreferMinion then
			local okO = pcall(calcs.offence, probeEnv, probeEnv.player, mainSkill)
			if okO then
				dpsPct = computeDpsPct(probeOutBuf)
			end
		end
		return dpsPct, ehpPct, maxHitPct
	end

	local function runOffOnlyProbe(mods)
		if not mainSkill or not basePreOffOut then
			return 0
		end
		tableClear(overlayDB.mods)
		tableClear(overlayDB.conditions)
		tableClear(overlayDB.multipliers)
		overlayDB.parent = basePostDefModDB
		for k, v in pairs(basePostDefModDB.conditions) do overlayDB.conditions[k] = v end
		for _, m in ipairs(mods) do overlayDB:AddMod(m) end

		tableClear(probeOutBuf)
		for k, v in pairs(basePreOffOut) do probeOutBuf[k] = v end

		probeEnv.player.modDB = overlayDB
		probeEnv.modDB = overlayDB
		probeEnv.player.output = probeOutBuf
		resetPooledSkillML()

		local okO = pcall(calcs.offence, probeEnv, probeEnv.player, mainSkill)
		if not okO then
			return 0
		end
		return computeDpsPct(probeOutBuf)
	end

	local function runMinionDmgProbe()
		local m = probeEnv.minion
		if m and m.modDB and m.mainSkill and m.output then
			local mChild = new("ModDB"):ModDB(m.modDB)
			mChild.actor = m
			for k, v in pairs(m.modDB.conditions) do mChild.conditions[k] = v end
			mChild:AddMod(modLib.createMod("Damage", "INC", 40, "Probe"))
			local savedDB = m.modDB
			local savedOut = m.output
			local savedBParent = m.mainSkill.baseSkillModList and m.mainSkill.baseSkillModList.parent
			local savedSML = m.mainSkill.skillModList
			local mOutCopy = { }
			for k, v in pairs(savedOut) do mOutCopy[k] = v end
			m.modDB = mChild
			m.output = mOutCopy
			if m.mainSkill.baseSkillModList then
				m.mainSkill.baseSkillModList.parent = mChild
				m.mainSkill.skillModList = new("ModList"):ModList(m.mainSkill.baseSkillModList)
			end
			local okM = pcall(calcs.offence, probeEnv, m, m.mainSkill)
			m.modDB = savedDB
			m.output = savedOut
			if m.mainSkill.baseSkillModList then
				m.mainSkill.baseSkillModList.parent = savedBParent
				m.mainSkill.skillModList = savedSML
			end
			if okM then
				local combinedOut = { Minion = mOutCopy }
				if dpsKey and baseOut[dpsKey] ~= nil then
					combinedOut[dpsKey] = baseOut[dpsKey]
				elseif baseOut.CombinedDPS ~= nil then
					combinedOut.CombinedDPS = baseOut.CombinedDPS
				end
				return computeDpsPct(combinedOut)
			end
		end
		if basePostDefModDB:Flag(nil, "MinionDamageAppliesToPlayer") then
			return runOffOnlyProbe({ modLib.createMod("Damage", "INC", 40, "Probe") })
		end
		return 0
	end

	local function addProbeResult(key, label, unit, dpsPct, ehpPct, maxHitPct)
		results[#results + 1] = {
			key = key,
			label = label,
			unit = unit,
			dpsPct = B.round2(dpsPct),
			ehpPct = B.round2(ehpPct),
			maxHitPct = B.round2(maxHitPct),
		}
	end

	local allEleCapped = (tonumber(baseOut.FireResist) or 0) >= (synthResistMax(baseOut, "Fire") or 75)
		and (tonumber(baseOut.ColdResist) or 0) >= (synthResistMax(baseOut, "Cold") or 75)
		and (tonumber(baseOut.LightningResist) or 0) >= (synthResistMax(baseOut, "Lightning") or 75)
	local chaosCappedOrCI = (baseOut.ChaosInoculation == true)
		or (basePostDefModDB:Flag(nil, "ChaosInoculation"))
		or ((tonumber(baseOut.ChaosResist) or 0) >= (synthResistMax(baseOut, "Chaos") or 75))
	local hasArmour = finitePosOrZero(baseOut.Armour) > 0
	local hasSpiritScaling = (tonumber(baseOut.SpiritUnreserved) or 0) < 0
		or basePostDefModDB:HasMod("INC", nil, "Spirit")

	local defProbes = {
		{ "life", "+100 Max Life", "+100 max Life", { modLib.createMod("Life", "BASE", 100, "Probe") }, false, true },
		{ "es", "+200 Energy Shield", "+200 Energy Shield", { modLib.createMod("EnergyShield", "BASE", 200, "Probe") }, false, true },
		{ "armour", "+500 Armour", "+500 Armour", { modLib.createMod("Armour", "BASE", 500, "Probe") }, false, true },
		{ "evasion", "+500 Evasion", "+500 Evasion", { modLib.createMod("Evasion", "BASE", 500, "Probe") }, false, true },
		-- Emit PoB 2's per-element ArmourAppliesTo*DamageTaken mods matching ModParser.lua
		-- (do not sum ArmourAppliesToElementalDamageTaken alongside them, as CalcDefence.lua
		-- adds both and would double-count +20% into +40%).
		{ "armour_ele", "+20% Armour to Ele", "+20% Armour applies to Ele", {
			modLib.createMod("ArmourAppliesToFireDamageTaken", "BASE", 20, "Probe"),
			modLib.createMod("ArmourAppliesToColdDamageTaken", "BASE", 20, "Probe"),
			modLib.createMod("ArmourAppliesToLightningDamageTaken", "BASE", 20, "Probe"),
		}, false, hasArmour },
		{ "spirit", "+30 Spirit", "+30 Spirit", { modLib.createMod("Spirit", "BASE", 30, "Probe") }, true, hasSpiritScaling },
		{ "ele_res", "+25% Ele Res", "+25% Ele Res", { modLib.createMod("ElementalResist", "BASE", 25, "Probe") }, false, not allEleCapped },
		{ "chaos_res", "+20% Chaos Res", "+20% Chaos Res", { modLib.createMod("ChaosResist", "BASE", 20, "Probe") }, false, not chaosCappedOrCI },
	}
	for _, p in ipairs(defProbes) do
		if p[6] then
			local dP, eP, mP = runDefAndOffProbe(p[4], p[5])
			addProbeResult(p[1], p[2], p[3], dP, eP, mP)
		else
			addProbeResult(p[1], p[2], p[3], 0, 0, 0)
		end
	end
	if baseHasBlock then
		local dP, eP, mP = runDefAndOffProbe({ modLib.createMod("BlockChance", "BASE", 10, "Probe") }, false)
		addProbeResult("block", "+10% Block Chance", "+10% Block Chance", dP, eP, mP)
	else
		addProbeResult("block", "+10% Block Chance", "+10% Block Chance", 0, 0, 0)
	end

	local mainSF = mainSkill and mainSkill.activeEffect and mainSkill.activeEffect.statSet and mainSkill.activeEffect.statSet.skillFlags or { }
	local mainST = mainSkill and mainSkill.skillTypes or { }
	local isAtkSkill = (mainSF.attack == true) or (SkillType and SkillType.Attack and mainST[SkillType.Attack] == true)
	local isSpellSkill = (mainSF.spell == true) or (mainSF.cast == true) or (SkillType and SkillType.Spell and mainST[SkillType.Spell] == true)
	local spellAppliesToAtk = basePostDefModDB:Flag(nil, "SpellDamageAppliesToAttacks")
	local canCrit = finitePosOrZero(baseOut.CritChance) > 0 and not (mainSkill and mainSkill.skillModList and mainSkill.skillModList:Flag(mainSkill.skillCfg, "NeverCrit"))
	local hasDot = finitePosOrZero(baseOut.TotalDotDPS) > 0 or finitePosOrZero(baseOut.TotalDot) > 0
		or finitePosOrZero(baseOut.IgniteDPS) > 0 or finitePosOrZero(baseOut.BleedDPS) > 0 or finitePosOrZero(baseOut.PoisonDPS) > 0

	local offProbes = {
		{ "atk_spd", "+15% Attack Speed", "+15% Attack Speed", { modLib.createMod("Speed", "INC", 15, "Probe", ModFlag.Attack) }, isAtkSkill },
		{ "cast_spd", "+15% Cast Speed", "+15% Cast Speed", { modLib.createMod("Speed", "INC", 15, "Probe", ModFlag.Cast) }, isSpellSkill },
		{ "crit", "+40% Crit Chance", "+40% Crit Chance", { modLib.createMod("CritChance", "INC", 40, "Probe") }, canCrit },
		{ "crit_dmg", "+35% Crit Damage", "+35% Crit Damage", { modLib.createMod("CritMultiplier", "BASE", 35, "Probe") }, canCrit },
		{ "phys_dmg", "+40% Phys Damage", "+40% Phys Damage", { modLib.createMod("PhysicalDamage", "INC", 40, "Probe") }, true },
		{ "ele_dmg", "+40% Ele Damage", "+40% Ele Damage", { modLib.createMod("ElementalDamage", "INC", 40, "Probe") }, true },
		{ "spell_dmg", "+40% Spell Damage", "+40% Spell Damage", { modLib.createMod("Damage", "INC", 40, "Probe", ModFlag.Spell) }, isSpellSkill or spellAppliesToAtk },
		{ "dot_dmg", "+40% DoT Damage", "+40% DoT Damage", { modLib.createMod("Damage", "INC", 40, "Probe", ModFlag.Dot) }, hasDot },
	}
	for _, p in ipairs(offProbes) do
		local dP = (dpsPreferMinion or not p[5]) and 0 or runOffOnlyProbe(p[4])
		addProbeResult(p[1], p[2], p[3], dP, 0, 0)
	end
	addProbeResult("minion_dmg", "+40% Minion Damage", "+40% Minion Damage", runMinionDmgProbe(), 0, 0)

	-- Restore probeEnv cleanly before running the single +1 Level of All Skills probe
	probeEnv.player.modDB = preDefModDB
	probeEnv.modDB = preDefModDB
	probeEnv.player.output = baseOut
	if mainSkill and mainSkill.baseSkillModList then
		mainSkill.baseSkillModList.parent = origBaseParent
		mainSkill.skillModList = origSkillModList
	end

	-- +1 Level of All Skills: ultra-fast single-skill level+1 rebuild (~0.5ms) with exact
	-- fallback to accelerated initEnv for minion/triggered/multi-part skills.
	local lvlDpsPct = 0
	local usedFastLvl = false
	if mainSkill and not dpsPreferMinion and not mainSkill.minion and not mainSkill.triggeredBy
		and mainSkill.activeEffect and mainSkill.activeEffect.grantedEffect
		and type(calcs.createActiveSkill) == "function" and type(calcs.buildActiveSkillModList) == "function"
		and basePreOffOut
	then
		local ae = mainSkill.activeEffect
		local ge = ae.grantedEffect
		local nextLvl = (tonumber(ae.level) or 1) + 1
		if type(ge.levels) == "table" and ge.levels[nextLvl] then
			local savedSupportLvls = { }
			if type(mainSkill.supportList) == "table" then
				for si, se in ipairs(mainSkill.supportList) do
					if type(se) == "table" then
						savedSupportLvls[si] = se.activeSkillLevel
					end
				end
			end
			local okFastLvl, fastPct = pcall(function()
				local aeCopy = {
					grantedEffect = ge,
					level = nextLvl,
					quality = ae.quality or 0,
					srcInstance = ae.srcInstance,
					gemData = ae.gemData,
					statSet = ae.statSet and { index = ae.statSet.index or 1 } or { index = 1 },
					statSetCalcs = ae.statSetCalcs and { index = ae.statSetCalcs.index or 1 } or { index = 1 },
				}
				local lvlSkill = calcs.createActiveSkill(aeCopy, mainSkill.supportList or { }, probeEnv, probeEnv.player, mainSkill.socketGroup, mainSkill.summonSkill)
				calcs.buildActiveSkillModList(probeEnv, lvlSkill)
				if lvlSkill.baseSkillModList then
					lvlSkill.baseSkillModList.parent = basePostDefModDB
					lvlSkill.skillModList = new("ModList"):ModList(lvlSkill.baseSkillModList)
				end
				tableClear(probeOutBuf)
				for k, v in pairs(basePreOffOut) do probeOutBuf[k] = v end
				probeEnv.player.modDB = basePostDefModDB
				probeEnv.modDB = basePostDefModDB
				probeEnv.player.output = probeOutBuf
				probeEnv.player.mainSkill = lvlSkill
				calcs.offence(probeEnv, probeEnv.player, lvlSkill)
				return computeDpsPct(probeOutBuf)
			end)
			if type(mainSkill.supportList) == "table" then
				for si, se in ipairs(mainSkill.supportList) do
					if type(se) == "table" then
						se.activeSkillLevel = savedSupportLvls[si]
					end
				end
			end
			probeEnv.player.modDB = preDefModDB
			probeEnv.modDB = preDefModDB
			probeEnv.player.mainSkill = mainSkill
			probeEnv.player.output = baseOut
			if okFastLvl and type(fastPct) == "number" then
				lvlDpsPct = fastPct
				usedFastLvl = true
			end
		end
	end
	if not usedFastLvl and cp then
		B.restoreMutableBaseDB(cp, ce, B.cachedBaseMutableSnap)
		local lvlCP = new("ModDB"):ModDB(cp)
		for k, v in pairs(cp.conditions) do lvlCP.conditions[k] = v end
		lvlCP:AddMod(modLib.createMod("GemProperty", "LIST", { keyword = "all", key = "level", value = 1, keyOfScaledMod = "value" }, "Probe"))
		local okLvl, lvlEnv = pcall(calcs.initEnv, build, "CALCULATOR", { weaponSet = activeWeaponSet }, {
			cachedPlayerDB = lvlCP,
			cachedEnemyDB = ce,
			cachedMinionDB = cm,
		})
		if okLvl and lvlEnv then
			lvlEnv.triggerSourceCache = { }
			local okLP = pcall(calcs.perform, lvlEnv, true)
			if okLP and lvlEnv.player and lvlEnv.player.output then
				lvlDpsPct = computeDpsPct(lvlEnv.player.output)
			end
		end
	end
	addProbeResult("all_lvls", "+1 All Skill Levels", "+1 Level of All Skills", lvlDpsPct, 0, 0)

	return results
end

methods.build_profile_metrics = function()
	ensureBuildLoaded()
	local rev = build.outputRevision or 0
	if cachedProfileBuild == build and cachedProfileRev == rev and cachedProfileMetrics then
		return cachedProfileMetrics
	end
	local t0 = os.clock()
	local bench = buildEncounterBench()
	local tSens = os.clock()
	local sensitivities = B.computeStatSensitivities()
	local sensMs = math.floor((os.clock() - tSens) * 10000 + 0.5) / 10
	local leverage = computeSlotLeverage()
	wipeCalcGlobalCache()
	local elapsedMs = math.floor((os.clock() - t0) * 10000 + 0.5) / 10
	local res = {
		ok = true,
		encounter_bench = bench,
		slot_leverage = leverage,
		statSensitivities = sensitivities,
		sensitivity_ms = sensMs,
		elapsed_ms = elapsedMs,
	}
	cachedProfileBuild = build
	cachedProfileRev = rev
	cachedProfileMetrics = res
	return res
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
	local allocatedKeystones = json.array({ })
	local seenKeystones = { }
	local function addKeystoneToken(name)
		if type(name) == "string" and name ~= "" then
			local low = name:lower()
			if not seenKeystones[low] then
				seenKeystones[low] = true
				allocatedKeystones[#allocatedKeystones + 1] = name
			end
		end
	end
	local grantedNotables = json.array({ })
	local seenGrantedNotables = { }
	local function addGrantedNotable(name)
		if type(name) == "string" and name ~= "" then
			local low = name:lower()
			if not seenGrantedNotables[low] then
				seenGrantedNotables[low] = true
				grantedNotables[#grantedNotables + 1] = name
			end
		end
	end
	local allocatedNotables = json.array({ })
	local seenAllocatedNotables = { }
	local function addAllocatedNotable(name)
		if type(name) == "string" and name ~= "" then
			local low = name:lower()
			if not seenAllocatedNotables[low] then
				seenAllocatedNotables[low] = true
				allocatedNotables[#allocatedNotables + 1] = name
			end
		end
	end
	local tree = build.spec and build.spec.tree
	local specAlloc = build.spec and build.spec.allocNodes
	if specAlloc then
		for nid, _ in pairs(specAlloc) do
			if type(nid) == "number" then
				allocIds[#allocIds + 1] = nid
				local n = tree and tree.nodes and tree.nodes[nid]
				if type(n) == "table" and type(n.dn) == "string" and n.dn ~= "" then
					if n.type == "Keystone"
						or (n.type == "Notable" and type(n.ascendancyName) == "string" and n.ascendancyName ~= "")
					then
						addKeystoneToken(n.dn)
					end
					if n.type == "Notable"
						or n.type == "Keystone"
						or (type(n.ascendancyName) == "string" and n.ascendancyName ~= "")
					then
						addAllocatedNotable(n.dn)
					end
				end
			end
		end
	end
	-- True passive points spent net of ClassStart/AscendClassStart/Ascendancy/shared weapon-set points
	local passivePointsUsed = nil
	if build.spec and type(build.spec.CountAllocNodes) == "function" then
		local okCnt, ptsUsed, _, _, _, ws1, ws2, ws3 = pcall(build.spec.CountAllocNodes, build.spec)
		if okCnt and type(ptsUsed) == "number" then
			local w1, w2, w3 = tonumber(ws1) or 0, tonumber(ws2) or 0, tonumber(ws3) or 0
			local shared = (w1 + w2 + w3) - math.max(w1, w2, w3)
			passivePointsUsed = math.max(0, ptsUsed - shared)
		end
	end
	-- Include item/jewel-granted Keystones, Ascendancy Notables & non-tree Granted Notables from mainEnv
	local mainEnv = build.calcsTab and build.calcsTab.mainEnv
	if type(mainEnv) == "table" then
		if type(mainEnv.grantedPassives) == "table" then
			for nid, val in pairs(mainEnv.grantedPassives) do
				if val then
					local n = (type(val) == "table" and val)
						or (type(mainEnv.allocNodes) == "table" and mainEnv.allocNodes[nid])
						or (tree and tree.nodes and tree.nodes[nid])
					if type(n) == "table" and type(n.dn) == "string" and n.dn ~= "" then
						if n.type == "Notable" or n.type == nil then
							addGrantedNotable(n.dn)
						end
					elseif type(nid) == "string" and nid ~= "" then
						addGrantedNotable(nid)
					end
				end
			end
		end
		if type(mainEnv.allocNodes) == "table" then
			for nid, node in pairs(mainEnv.allocNodes) do
				local n = (type(node) == "table" and node) or (tree and tree.nodes and tree.nodes[nid])
				if type(n) == "table" and type(n.dn) == "string" and n.dn ~= "" then
					if n.type == "Keystone"
						or (n.type == "Notable" and type(n.ascendancyName) == "string" and n.ascendancyName ~= "")
					then
						addKeystoneToken(n.dn)
					end
					if n.type == "Notable" and not (specAlloc and specAlloc[nid] ~= nil) then
						addGrantedNotable(n.dn)
					end
				end
			end
		end
		local modDB = mainEnv.player and mainEnv.player.modDB
		if modDB and type(modDB.List) == "function" then
			local okList, ksList = pcall(function() return modDB:List(nil, "Keystone") end)
			if okList and type(ksList) == "table" then
				for _, ksName in ipairs(ksList) do
					addKeystoneToken(ksName)
				end
			end
		end
	end
	table.sort(allocIds)
	table.sort(allocatedKeystones)
	table.sort(allocatedNotables)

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
		local grpWeaponSet = json.null
		if type(grp.weaponSet) == "number" then
			grpWeaponSet = grp.weaponSet
		elseif grp.set1 == false and grp.set2 ~= false then
			grpWeaponSet = 2
		elseif grp.set2 == false and grp.set1 ~= false then
			grpWeaponSet = 1
		elseif type(grp.slot) == "string" then
			if grp.slot:match("Swap$") or grp.slot:match("Set 2$") then
				grpWeaponSet = 2
			elseif grp.slot == "Weapon 1" or grp.slot == "Weapon 2" then
				grpWeaponSet = 1
			end
		end
		skills[#skills + 1] = {
			index = gi,
			label = getSkillGroupLabel(grp),
			enabled = grp.enabled ~= false,
			isMain = (gi == build.mainSocketGroup),
			weaponSet = grpWeaponSet,
			gems = gList,
		}
	end

	local items = { }
	local weaponSetItems = { }
	local equippedAmuletAnoint = json.null
	if build.itemsTab and build.itemsTab.orderedSlots and build.itemsTab.items then
		local activeWeaponSet = getActiveWeaponSet()
		for _, slot in ipairs(build.itemsTab.orderedSlots) do
			local sname = slot and slot.slotName
			local shown = isSlotActiveForWeaponSet(slot, activeWeaponSet)
			if type(sname) == "string" and not sname:match("Socket") and slot.selItemId and slot.selItemId ~= 0 and build.itemsTab.items[slot.selItemId] then
				local it = build.itemsTab.items[slot.selItemId]
				local subType = (it.base and type(it.base.subType) == "string") and it.base.subType or ""
				if shown then
					items[sname] = {
						name = it.name or "",
						title = it.title or "",
						base = it.baseName or "",
						rarity = it.rarity or "",
						type = it.type or "",
						subType = subType,
					}
					if sname == "Amulet" then
						local anoint = Craft.extractAnointNotable(it)
						if type(anoint) == "string" and anoint ~= "" then
							equippedAmuletAnoint = anoint
							addGrantedNotable(anoint)
						end
					end
				end
				if not slot.inactive and sname:match("^Weapon [12]") then
					local ws = slot.weaponSet
					if ws == nil then
						if sname:match("Swap$") or sname:match("Set 2$") then
							ws = 2
						elseif sname:match("Set (%d+)$") then
							ws = tonumber(sname:match("Set (%d+)$"))
						else
							ws = 1
						end
					end
					weaponSetItems[sname] = {
						name = it.name or "",
						title = it.title or "",
						base = it.baseName or "",
						rarity = it.rarity or "",
						type = it.type or "",
						subType = subType,
						weaponSet = ws,
					}
				end
			end
		end
	end
	table.sort(grantedNotables)

	local snapFields = (params and type(params.fields) == "table" and params.fields ~= json.null) and params.fields or nil
	local baseStats = extractStatsForFields(
		build.calcsTab and build.calcsTab.mainOutput,
		snapFields
	)
	local snapModDB = mainEnv and mainEnv.player and mainEnv.player.modDB
	B.stampSyntheticBaseFlags(baseStats, snapModDB)
	local liveSkills = B.extractLiveSkills()

	return {
		ok = true,
		character = ch,
		allocatedNodeIds = allocIds,
		passivePointsUsed = passivePointsUsed,
		allocatedKeystones = allocatedKeystones,
		allocatedNotables = allocatedNotables,
		equippedAmuletAnoint = equippedAmuletAnoint,
		grantedNotables = grantedNotables,
		skills = skills,
		liveSkills = liveSkills,
		items = items,
		weaponSetItems = weaponSetItems,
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
	local rawCode = optStr(params and params.code)
	if not rawCode then error("params.code is required", 0) end
	local code = rawCode:gsub("%s+", ""):gsub("-", "+"):gsub("_", "/")
	local ok, decoded = pcall(common.base64.decode, code)
	if not ok or not decoded then
		error("base64 decode failed", 0)
	end
	local xmlText, inflateErr = Inflate(decoded)
	if not xmlText or xmlText == "" then
		error("zlib inflate failed: " .. tostring(inflateErr or "empty output"), 0)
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
		label = optStr(params and params.label) or "",
		enabled = true,
		gemList = { },
	}
	local slotName = optStr(params and params.slot)
	if slotName then
		newGroup.slot = slotName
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
	if not params or not tonumber(params.groupIndex) or not tonumber(params.gemIndex) then
		error("params.groupIndex and params.gemIndex are required", 0)
	end
	local group = requireGroup(params.groupIndex)
	local gem = group.gemList[tonumber(params.gemIndex)]
	if not gem then error("unknown gem index " .. tostring(params.gemIndex), 0) end
	if params.level ~= nil and params.level ~= json.null then gem.level = tonumber(params.level) end
	if params.quality ~= nil and params.quality ~= json.null then gem.quality = tonumber(params.quality) end
	if params.enabled ~= nil and params.enabled ~= json.null then gem.enabled = params.enabled end
	build.skillsTab:ProcessSocketGroup(group)
	refreshBuild()
	return { ok = true }
end

methods.add_gem = function(params)
	ensureBuildLoaded()
	local gemId = optStr(params and params.gemId)
	local skillId = optStr(params and params.skillId)
	if not params or not tonumber(params.groupIndex) or not (gemId or skillId) then
		error("params.groupIndex and params.gemId (or params.skillId) are required", 0)
	end
	local group = requireGroup(params.groupIndex)
	local gemInstance = {
		nameSpec = optStr(params.nameSpec) or "",
		gemId = gemId,
		skillId = skillId,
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
	ensureAllUniquesRawLoaded()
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
	local slotName = optStr(params and params.slot)
	if not slotName then error("params.slot is required", 0) end
	local matches = getUniquesForSlot(slotName)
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
	local var = optStr(params and params.var)
	if not var then error("params.var is required", 0) end
	local configTab = build.configTab
	local input = configTab.configSets[configTab.activeConfigSetId].input
	if params.value == nil or params.value == json.null then
		input[var] = nil
	else
		input[var] = params.value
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
	if output.Life and (build.characterLevel or 1) >= 30 and output.Life < 500 and not output.ChaosInoculation then
		warn("Life is %.0f, which looks very low for character level %d", output.Life, build.characterLevel or 0)
	end
	if output.EnergyShield and output.EnergyShield > 0 and output.Life and output.Life < 200 and not output.ChaosInoculation then
		warn("Low-life/CI-style build detected without full Chaos Inoculation coverage; verify chaos damage handling")
	end
	return { warnings = warnings }
end

-- ===========================================================================
-- Craft M0 RPCs: export_craft_pool & eval_mod_removal
-- ===========================================================================

function Craft.findActiveTreeNodes()
	if build and build.spec and build.spec.tree and type(build.spec.tree.nodes) == "table" then
		return build.spec.tree.nodes
	end
	if main and type(main.tree) == "table" then
		local bestVer = nil
		for ver, t in pairs(main.tree) do
			if type(t) == "table" and type(t.nodes) == "table" then
				if not bestVer or tostring(ver) > tostring(bestVer) then
					bestVer = ver
				end
			end
		end
		if bestVer then
			return main.tree[bestVer].nodes
		end
	end
	-- Fallback: load latest 1_0 raw tree data read-only without mutating main.tree
	local okTree, rawTree = pcall(rawLoadModule, "TreeData/1_0/tree.lua")
	if okTree and type(rawTree) == "table" and type(rawTree.nodes) == "table" then
		return rawTree.nodes
	end
	return nil
end

methods.export_craft_pool = function()
	local treeNodes = Craft.findActiveTreeNodes()
	local payload = Craft.buildCraftPoolPayload(data and data.itemBases, treeNodes)
	treeNodes = nil
	collectgarbage("collect")
	return payload
end

function Craft.stripAdvancedRanges(line)
	if type(line) ~= "string" then
		return ""
	end
	local s = line:gsub("^%s+", "")
	while s:sub(1, 1) == "{" do
		local nextS, n = s:gsub("^%b{}%s*", "", 1)
		if n == 0 then
			break
		end
		s = nextS
	end
	s = s:gsub("%s*%(%a+%)%s*$", "")
	s = s:gsub("(%-?%d+%.?%d*)%((%-?%d+%.?%d*%-%-?%d+%.?%d*)%)", "%1")
	s = s:gsub("(%-?%d+%.?%d*)%((%-?%d+%.?%d*)%)", "%1")
	s = s:gsub("^%s+", ""):gsub("%s+$", "")
	return s
end

function Craft.removeModLineFromItemText(itemText, targetLine)
	if type(itemText) ~= "string" or type(targetLine) ~= "string" or targetLine == "" then
		return itemText, false
	end
	local targets = { }
	for sub in targetLine:gmatch("[^\r\n]+") do
		local trimmed = sub:gsub("^%s+", ""):gsub("%s+$", "")
		if trimmed ~= "" then
			targets[#targets + 1] = {
				exact = trimmed,
				norm = Craft.stripAdvancedRanges(trimmed):lower(),
				removed = false,
			}
		end
	end
	if #targets == 0 then
		return itemText, false
	end
	local normalized = itemText:gsub("\r\n", "\n")
	local lines = { }
	for line in (normalized .. "\n"):gmatch("([^\n]*)\n") do
		lines[#lines + 1] = line
	end
	if #lines > 0 and lines[#lines] == "" then
		lines[#lines] = nil
	end
	local kept = { }
	local removedAny = false
	local removedIndices = { }
	local targetLow = targetLine:lower()
	local targetWantsFractured = targetLow:find("(fractured)", 1, true) ~= nil
		or targetLow:find("{fractured}", 1, true) ~= nil
	local inNonExplicitBlock = false
	local inFracturedBlock = false
	local hasImplicitsHeader = (normalized:find("\nImplicits:%s*%d+") ~= nil)
		or (normalized:find("^Implicits:%s*%d+") ~= nil)
	local hasItemLevel = normalized:find("Item Level:", 1, true) ~= nil
	local seenItemLevel = not hasItemLevel
	local afterItemLevelSep = (not hasImplicitsHeader) and seenItemLevel
	local implicitsRemaining = 0
	for i = 1, #lines do
		local raw = lines[i]
		local trimmed = raw:gsub("^%s+", ""):gsub("%s+$", "")
		local lowTrim = trimmed:lower()
		local isStandaloneBrace = trimmed:sub(1, 1) == "{" and trimmed:sub(-1) == "}"
		local isImplicitsHeaderLine = false
		local isCountedImplicit = false

		if trimmed:match("^%-%-%-%-%-%-%-%-") then
			inNonExplicitBlock = false
			inFracturedBlock = false
			if seenItemLevel and not hasImplicitsHeader then
				afterItemLevelSep = true
			end
		elseif trimmed:match("^Item Level:") then
			seenItemLevel = true
		elseif trimmed:match("^Implicits:%s*%d+$") then
			implicitsRemaining = tonumber(trimmed:match("^Implicits:%s*(%d+)$")) or 0
			afterItemLevelSep = true
			inNonExplicitBlock = false
			inFracturedBlock = false
			isImplicitsHeaderLine = true
		elseif implicitsRemaining > 0 and trimmed ~= "" then
			implicitsRemaining = implicitsRemaining - 1
			isCountedImplicit = true
		elseif isStandaloneBrace then
			-- Match Alt+Ctrl+C `{ ... }` headers strictly by leading modifier class so
			-- affix names like "Enchanter's", "of the Enchanter", "Trenchant", or "Runic"
			-- never falsely trigger non-explicit block detection.
			local hdr = lowTrim:match("^%{%s*(.-)%s*%}$") or ""
			local rest = hdr
			local hdrFractured = false
			while true do
				local qual, after = rest:match("^(%a+)%s+(.+)$")
				if qual == "fractured" then
					hdrFractured = true
					rest = after
				elseif qual == "desecrated" or qual == "corrupted" or qual == "bloodmarked" then
					rest = after
				else
					break
				end
			end
			if rest == "fractured" then
				hdrFractured = true
			end
			local isNonExplicitHdr = rest:match("^implicit%f[%W]") ~= nil
				or rest:match("^enchant%f[%W]") ~= nil
				or rest:match("^enchantment%f[%W]") ~= nil
				or rest:match("^rune%f[%W]") ~= nil
				or rest:match("^soul%s+core%f[%W]") ~= nil
			local isExplicitHdr = rest:match("^prefix%s+modifier%f[%W]") ~= nil
				or rest:match("^suffix%s+modifier%f[%W]") ~= nil
				or rest:match("^prefix%f[%W]") ~= nil
				or rest:match("^suffix%f[%W]") ~= nil
				or (hdrFractured and (rest:match("^modifier%f[%W]") ~= nil or rest == "fractured"))
			if isNonExplicitHdr then
				inNonExplicitBlock = true
				inFracturedBlock = false
			elseif isExplicitHdr then
				inNonExplicitBlock = false
				inFracturedBlock = hdrFractured
			end
		end

		local inlineNonExplicit = false
		local inlineFractured = false
		if not isStandaloneBrace and trimmed:sub(1, 1) == "{" then
			local scan = lowTrim
			while true do
				local tag, afterTag = scan:match("^(%b{})(.+)$")
				if not tag then
					break
				end
				if tag == "{implicit}" or tag == "{enchant}" or tag == "{rune}" then
					inlineNonExplicit = true
				elseif tag == "{fractured}" then
					inlineFractured = true
				end
				scan = afterTag:gsub("^%s+", "")
			end
		end

		local isFracturedLine = inFracturedBlock
			or inlineFractured
			or lowTrim:sub(-11) == "(fractured)"
		local isNonExplicitLine = inNonExplicitBlock
			or inlineNonExplicit
			or isImplicitsHeaderLine
			or isCountedImplicit
			or not afterItemLevelSep
			or lowTrim:sub(-10) == "(implicit)"
			or lowTrim:sub(-9) == "(enchant)"
			or lowTrim:sub(-6) == "(rune)"
			or lowTrim:find("^bonded:", 1) ~= nil
			or (not targetWantsFractured and isFracturedLine)
			or (targetWantsFractured and not isFracturedLine)
			or isStandaloneBrace

		local matched = false
		if not isNonExplicitLine then
			local norm = Craft.stripAdvancedRanges(trimmed):lower()
			for _, t in ipairs(targets) do
				if not t.removed and (trimmed == t.exact or norm == t.norm) then
					t.removed = true
					matched = true
					removedAny = true
					removedIndices[i] = true
					break
				end
			end
		end
		if not matched then
			kept[#kept + 1] = { idx = i, text = raw }
		end
	end
	-- If we removed all body lines under an Alt+Ctrl+C `{ Prefix/Suffix Modifier ... }`
	-- header, drop that orphaned header line too so PoB doesn't misapply it to the next mod.
	local finalLines = { }
	for k = 1, #kept do
		local cur = kept[k]
		local t = cur.text:gsub("^%s+", ""):gsub("%s+$", "")
		local isModHeader = t:sub(1, 1) == "{" and t:sub(-1) == "}" and t:lower():find("modifier", 1, true) ~= nil
		local dropHeader = false
		if isModHeader then
			local nextKept = kept[k + 1]
			local nextIsBody = false
			if nextKept then
				local nt = nextKept.text:gsub("^%s+", ""):gsub("%s+$", "")
				if nt ~= "" and not nt:match("^%-%-%-%-%-%-%-%-") and not (nt:sub(1, 1) == "{" and nt:sub(-1) == "}") then
					nextIsBody = true
				end
			end
			if not nextIsBody and removedIndices[cur.idx + 1] then
				dropHeader = true
			end
		end
		if not dropHeader then
			finalLines[#finalLines + 1] = cur.text
		end
	end
	return table.concat(finalLines, "\n"), removedAny
end

function Craft.evalIsolatedSnapshot(calcs, slotName, itemObj, ws, usedFullDPS, lockedKey, lockedPreferMinion, isoTpl)
	-- CRITICAL: Always use a private isolated env allocated inside eval_mod_removal
	-- (NEVER touch cachedTemplateEnvByWS!) while safely reusing read-only base ModDBs.
	local slotOverride = {
		repSlotName = slotName,
		repItem = itemObj,
		weaponSet = ws,
	}
	local slotObj = build and build.itemsTab and build.itemsTab.slots and build.itemsTab.slots[slotName] or nil
	local eqItem = (slotObj and slotObj.selItemId and slotObj.selItemId ~= 0 and build.itemsTab.items)
		and build.itemsTab.items[slotObj.selItemId] or nil
	if itemObj and slotObj and not slotObj.active then
		if itemObj.type == "Flask" then
			slotOverride.toggleFlask = itemObj
		elseif itemObj.type == "Charm" then
			slotOverride.toggleCharm = itemObj
		end
	end
	local env, cp, ce, cm
	if isoTpl and isoTpl.safe and isoTpl.env and isoTpl.mainSkill
		and A.canUseItemSwapAccel(slotName, itemObj, eqItem, slotOverride)
		and not (A.isWeaponOrOffhandSlot(slotName) and isoTpl.hasMinionUseWeapon)
	then
		local te = isoTpl.env
		te.player.mainSkill = isoTpl.mainSkill
		te.minion = nil
		if type(te.requirementsTableGems) == "table" then
			for gi = #te.requirementsTableGems, isoTpl.baseGemsLen + 1, -1 do
				te.requirementsTableGems[gi] = nil
			end
		end
		B.restoreMutableBaseDB(isoTpl.cp, isoTpl.ce, isoTpl.mutableSnap)
		local okInit, e = pcall(calcs.initEnv, build, "CALCULATOR", slotOverride, {
			cachedPlayerDB = isoTpl.cp,
			cachedEnemyDB = isoTpl.ce,
			cachedMinionDB = isoTpl.cm,
			env = te,
			accelerate = A.itemSwapAccel,
		})
		if okInit and e then
			A.restoreTemplateSkillsAfterAccelInit(isoTpl, e)
			A.refreshAccelWeaponData(isoTpl, e)
			e.player.mainSkill = isoTpl.mainSkill
			e.override = slotOverride
			env = e
		else
			isoTpl.safe = false
		end
	end
	if not env then
		local specEnv = getBaseDBSpecEnv()
		local okInit, e, c1, c2, c3 = pcall(calcs.initEnv, build, "CALCULATOR", slotOverride, specEnv)
		if not okInit or not e then
			return nil
		end
		if not specEnv then
			storeBaseDBCache(c1, c2, c3)
		end
		env, cp, ce, cm = e, c1, c2, c3
	end
	env.buildBreakdown = false
	env.triggerSourceCache = { }
	local okPerf = runPerformCapturingPreOffence(calcs, env, false)
	if not okPerf or not env.player or not env.player.output then
		return nil
	end
	local out = env.player.output
	if usedFullDPS then
		local directSafe = checkEnvSafeForDirectOffence(env, calcs, itemObj)
		local fastCombined, fastDot = tryComputeFullDPSFast(calcs, env, out, itemObj, directSafe, { }, { })
		if fastCombined ~= nil then
			out.FullDPS = fastCombined
			out.FullDotDPS = fastDot
		else
			local fullSpec = getBaseDBSpecEnv() or { }
			fullSpec.env = nil
			fullSpec.triggerSourceCache = env.triggerSourceCache
			local okFull, fullRes = pcall(calcs.calcFullDPS, build, "CALCULATOR", slotOverride, fullSpec)
			if okFull and fullRes then
				out.FullDPS = fullRes.combinedDPS
				out.FullDotDPS = fullRes.TotalDotDPS
			end
		end
	end
	local dps, chosenKey, chosenPrefer = pickLeverageDps(out, lockedKey, lockedPreferMinion)
	local ehp = finitePosOrZero(out.TotalEHP)
	local maxHit = computeWorstMaxHitForLeverage(out)
	local capped = { }
	for _, elem in ipairs({ "Fire", "Cold", "Lightning", "Chaos" }) do
		if elem == "Chaos" and out.ChaosInoculation then
			capped[elem] = true
		else
			local resVal = tonumber(out[elem .. "Resist"]) or 0
			local maxVal = synthResistMax(out, elem)
			if maxVal == nil then
				maxVal = 75
			end
			capped[elem] = (resVal >= maxVal)
		end
	end
	return {
		dps = dps,
		dpsKey = chosenKey,
		preferMinion = chosenPrefer,
		ehp = ehp,
		maxHit = maxHit,
		capped = capped,
	}
end

function Craft.buildIsolatedTemplate(calcs, ws)
	local specEnv = getBaseDBSpecEnv()
	local okInit, e, cp, ce, cm = pcall(calcs.initEnv, build, "CALCULATOR", { weaponSet = ws }, specEnv)
	if not okInit or not e then
		return nil
	end
	if not specEnv then
		storeBaseDBCache(cp, ce, cm)
	end
	local mutableSnap = (cp == cachedBasePlayerDB and B.cachedBaseMutableSnap) or B.snapshotMutableBaseDB(cp, ce)
	captureSharedEnvAccelMeta(e)
	local safe = (e.weaponSetEnvs == nil)
		and (not e._bridgeHasSocketOrGroupMods)
		and (not e._bridgeHollowPalm)
		and (not (e._bridgeExtraJewelFuncs and #e._bridgeExtraJewelFuncs > 0))
		and (not e._bridgeOverrideConditions)
		and (not e.radiusJewelList or #e.radiusJewelList == 0)
		and (not e.extraRadiusNodeList or next(e.extraRadiusNodeList) == nil)
		and (not e.grantedPassives or next(e.grantedPassives) == nil)
		and (not e.modDB.conditions["AffectedByEnergyBlade"])
		and (not e.theIronMass)
		and (not e.weaponModList1)
		and (not e.modDB:Flag(nil, "UseFacebreakerItemDamage"))
		and (not e.modDB:Flag(nil, "UseHollowPalmDamage"))
		and (not e.modDB:Flag(nil, "CanAttackAsOneHandMaceUnarmed"))
		and (not e.modDB:Flag(nil, "SocketRunesOnCharacter"))
		and (not (e.allocNodes and e.allocNodes[39935] and e.allocNodes[39935].dn == "Necromantic Talisman"))
	if not safe then
		return nil
	end
	local skillSnaps = nil
	local hasMinionUseWeapon = false
	local baseGemsLen = 0
	if e.player and type(e.player.activeSkillList) == "table" then
		skillSnaps, hasMinionUseWeapon = A.snapshotTemplateSkills(e)
		if type(e.requirementsTableGems) == "table" then
			local n = #e.requirementsTableGems
			if n > 0 and e.requirementsTableGems[n] and e.requirementsTableGems[n].source == "Support Gems" then
				e.requirementsTableGems[n] = nil
				n = n - 1
			end
			baseGemsLen = n
		end
	end
	local unarmedWD1 = (e.data and e.data.unarmedWeaponData and e.data.unarmedWeaponData[e.classId])
		and copyTable(e.data.unarmedWeaponData[e.classId]) or { }
	return {
		env = e,
		cp = cp,
		ce = ce,
		cm = cm,
		mutableSnap = mutableSnap,
		mainSkill = e.player and e.player.mainSkill or nil,
		skillSnaps = skillSnaps,
		hasMinionUseWeapon = hasMinionUseWeapon,
		unarmedWeaponData1 = unarmedWD1,
		baseGemsLen = baseGemsLen,
		safe = true,
	}
end

methods.eval_mod_removal = function(params)
	ensureBuildLoaded()
	if type(params) ~= "table" then
		error("params object is required", 0)
	end
	local itemText = optStr(params.itemText) or optStr(params.text)
	if not itemText then
		error("params.itemText is required", 0)
	end
	local slotName = optStr(params.slot)
	local fullItem = new("Item"):Item(itemText)
	if not fullItem or not fullItem.base then
		error("could not parse itemText", 0)
	end
	local activeWS = getActiveWeaponSet()
	if not slotName then
		for _, sl in ipairs(build.itemsTab.orderedSlots) do
			if isSlotActiveForWeaponSet(sl, activeWS) and build.itemsTab:IsItemValidForSlot(fullItem, sl.slotName) then
				slotName = sl.slotName
				break
			end
		end
	end
	if not slotName or not build.itemsTab.slots[slotName] then
		error("valid params.slot is required", 0)
	end
	local modsIn = (type(params.mods) == "table" and params.mods ~= json.null) and params.mods or { }
	local calcs = build.calcsTab and build.calcsTab.calcs
	if not calcs then
		error("PoB calcs engine unavailable", 0)
	end
	local slotObj = build.itemsTab.slots[slotName]
	local ws = (slotObj and slotObj.weaponSet) or activeWS
	local mainOut = build.calcsTab and build.calcsTab.mainOutput
	local usedFullDPS = (mainOut and mainOut.FullDPS ~= nil)

	-- Reuse a private per-weaponSet isolated template env (NEVER mutates cachedTemplateEnvByWS!)
	-- invalidated automatically whenever build or outputRevision changes.
	local rev = build.outputRevision or 0
	if B.evalModRemovalTplBuild ~= build or B.evalModRemovalTplRev ~= rev then
		tableClear(B.evalModRemovalTplByWS)
		B.evalModRemovalTplBuild = build
		B.evalModRemovalTplRev = rev
	end
	local eqItem = nil
	if slotObj and slotObj.selItemId and slotObj.selItemId ~= 0 then
		eqItem = build.itemsTab.items[slotObj.selItemId]
	end
	local isoTpl = nil
	if A.canUseItemSwapAccel(slotName, fullItem, eqItem, nil) then
		local cachedTpl = B.evalModRemovalTplByWS[ws]
		if cachedTpl == nil then
			local builtTpl = Craft.buildIsolatedTemplate(calcs, ws)
			B.evalModRemovalTplByWS[ws] = builtTpl or false
			cachedTpl = builtTpl
		end
		if cachedTpl and cachedTpl.safe and not (A.isWeaponOrOffhandSlot(slotName) and cachedTpl.hasMinionUseWeapon) then
			isoTpl = cachedTpl
		end
	end

	local fullSnap = Craft.evalIsolatedSnapshot(calcs, slotName, fullItem, ws, usedFullDPS, nil, nil, isoTpl)
	if not fullSnap then
		error("isolated PoB evaluation failed for full item", 0)
	end

	local deltas = json.array({ })
	local maxMods = math.min(#modsIn, 6)
	for i = 1, maxMods do
		local m = modsIn[i]
		local modIdx = (type(m) == "table" and tonumber(m.index)) or (i - 1)
		local modLine = (type(m) == "table" and optStr(m.line)) or (type(m) == "string" and m) or ""
		local strippedText, removed = Craft.removeModLineFromItemText(itemText, modLine)
		local dpsDeltaPct = 0.0
		local ehpDeltaPct = 0.0
		local maxHitDelta = 0.0
		local resUncapped = json.array({ })
		if removed then
			local okParse, strippedItem = pcall(function()
				return new("Item"):Item(strippedText)
			end)
			if okParse and strippedItem and strippedItem.base then
				local subSnap = Craft.evalIsolatedSnapshot(
					calcs, slotName, strippedItem, ws, usedFullDPS, fullSnap.dpsKey, fullSnap.preferMinion, isoTpl
				)
				if subSnap then
					if fullSnap.dps > 0 then
						dpsDeltaPct = ((subSnap.dps - fullSnap.dps) / fullSnap.dps) * 100.0
					end
					if fullSnap.ehp > 0 then
						ehpDeltaPct = ((subSnap.ehp - fullSnap.ehp) / fullSnap.ehp) * 100.0
					end
					maxHitDelta = subSnap.maxHit - fullSnap.maxHit
					for _, elem in ipairs({ "Fire", "Cold", "Lightning", "Chaos" }) do
						if fullSnap.capped[elem] and not subSnap.capped[elem] then
							resUncapped[#resUncapped + 1] = elem
						end
					end
				end
			end
		end
		deltas[#deltas + 1] = {
			mod_index = modIdx,
			mod_line = modLine,
			dps_delta_pct = cleanStatValue(dpsDeltaPct) or 0.0,
			ehp_delta_pct = cleanStatValue(ehpDeltaPct) or 0.0,
			max_hit_delta = cleanStatValue(maxHitDelta) or 0.0,
			res_uncapped = resUncapped,
		}
	end

	wipeCalcGlobalCache()
	B.trimParseModCache(false)
	return {
		ok = true,
		slot = slotName,
		fullDps = cleanStatValue(fullSnap.dps) or 0.0,
		fullEhp = cleanStatValue(fullSnap.ehp) or 0.0,
		fullMaxHit = cleanStatValue(fullSnap.maxHit) or 0.0,
		deltas = deltas,
	}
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
				local encodedLen = 0
				if callOk then
					encodedLen = writeFrame({ id = id, result = result }) or 0
				else
					writeFrame({ id = id, error = { message = tostring(result) } })
				end
				result = nil
				if encodedLen > 1048576 or request.method == "export_craft_pool" then
					collectgarbage("collect")
					collectgarbage("collect")
					tryMallocTrim()
				end
			end
		end
		-- Native LuaJIT setpause/setstepmul manages GC smoothly across long sessions
		-- without explicit step() calls forcing premature full-graph mark restarts.
	end
end
