-- Minimal, self-contained JSON encode/decode for the pob-mcp bridge.
-- Only handles what the bridge protocol needs: objects, arrays, strings,
-- numbers, booleans, and null. No external dependencies (LuaJIT 2.1 fast-path
-- via string.buffer / table.clear, with pure Lua 5.1 fallback).

local s_byte = string.byte
local s_sub = string.sub
local s_format = string.format
local s_char = string.char
local s_match = string.match
local t_concat = table.concat
local m_floor = math.floor
local m_abs = math.abs
local m_huge = math.huge
local type = type
local pairs = pairs
local next = next
local tonumber = tonumber
local getmetatable = getmetatable
local setmetatable = setmetatable
local error = error
local pcall = pcall

local hasSB, stringBuffer = pcall(require, "string.buffer")
local hasTableClear, t_clear = pcall(require, "table.clear")
if not hasTableClear then
	t_clear = function(t)
		for k in pairs(t) do
			t[k] = nil
		end
	end
end

local json = {}

-- Sentinel used for JSON `null`, since Lua `nil` can't live inside a table.
json.null = setmetatable({}, { __tostring = function() return "null" end })

-- Wrap a table so encode() treats it as a JSON array even if empty or if it
-- has non-sequential-looking content. Use for "always an array" fields.
local arrayMeta = { __jsonarray = true }
function json.array(t)
	t = t or {}
	return setmetatable(t, arrayMeta)
end

-- Returns array length for a plain sequential 1..n table, or nil otherwise.
-- Fast O(1) rejection for objects: any non-empty 1..n array must have t[1] ~= nil.
local function plainArrayLength(t)
	if t[1] == nil then
		return nil
	end
	local count = 0
	local maxIdx = 0
	for k in pairs(t) do
		if type(k) ~= "number" or k < 1 or k ~= m_floor(k) then
			return nil
		end
		count = count + 1
		if k > maxIdx then
			maxIdx = k
		end
	end
	if count == maxIdx then
		return count
	end
	return nil
end

local escapesByByte = {}
for b = 0, 31 do
	escapesByByte[b] = s_format("\\u%04x", b)
end
escapesByByte[34] = '\\"'  -- '"'
escapesByByte[92] = "\\\\" -- '\\'
escapesByByte[10] = "\\n"  -- '\n'
escapesByByte[13] = "\\r"  -- '\r'
escapesByByte[9]  = "\\t"  -- '\t'
escapesByByte[8]  = "\\b"  -- '\b'
escapesByByte[12] = "\\f"  -- '\f'

-- ===========================================================================
-- Encoder (LuaJIT 2.1 string.buffer fast-path + pure Lua fallback)
-- ===========================================================================

local sharedSeen = {}
local seenInUse = false

if hasSB and stringBuffer and stringBuffer.new then
	local sharedEncBuf = stringBuffer.new(8192)
	local encBufInUse = false

	local function encodeStringSB(s, sb)
		local len = #s
		local i = 1
		while i <= len do
			local b = s_byte(s, i)
			if b < 32 or b == 34 or b == 92 then
				sb:put('"')
				local chunkStart = 1
				while i <= len do
					local c = s_byte(s, i)
					if c < 32 or c == 34 or c == 92 then
						if i > chunkStart then
							sb:put(s_sub(s, chunkStart, i - 1))
						end
						sb:put(escapesByByte[c])
						chunkStart = i + 1
					end
					i = i + 1
				end
				if chunkStart <= len then
					sb:put(s_sub(s, chunkStart, len))
				end
				sb:put('"')
				return
			end
			i = i + 1
		end
		sb:put('"', s, '"')
	end

	local encodeValueSB
	encodeValueSB = function(v, sb, seen)
		if v == nil or v == json.null then
			sb:put("null")
			return
		end
		local t = type(v)
		if t == "number" then
			if v ~= v or v == m_huge or v == -m_huge then
				sb:put("null")
			elseif v == m_floor(v) then
				local av = m_abs(v)
				if av < 2147483648 then
					if v == 0 then
						sb:put("0")
					else
						sb:put(v)
					end
				elseif av < 1e15 then
					sb:putf("%.0f", v)
				else
					sb:putf("%.17g", v)
				end
			else
				sb:putf("%.17g", v)
			end
			return
		elseif t == "string" then
			encodeStringSB(v, sb)
			return
		elseif t == "boolean" then
			sb:put(v and "true" or "false")
			return
		elseif t == "table" then
			if seen[v] then
				error("json.encode: cannot encode a table that contains itself")
			end
			seen[v] = true
			local mt = getmetatable(v)
			if mt == arrayMeta then
				local len = #v
				if len == 0 then
					sb:put("[]")
				else
					sb:put("[")
					for i = 1, len do
						if i > 1 then
							sb:put(",")
						end
						encodeValueSB(v[i], sb, seen)
					end
					sb:put("]")
				end
			elseif mt and mt.__jsonarray then
				local maxIdx = 0
				for k in pairs(v) do
					if type(k) == "number" and k > maxIdx then
						maxIdx = k
					end
				end
				if maxIdx == 0 then
					sb:put("[]")
				else
					sb:put("[")
					for i = 1, maxIdx do
						if i > 1 then
							sb:put(",")
						end
						encodeValueSB(v[i], sb, seen)
					end
					sb:put("]")
				end
			elseif next(v) == nil then
				sb:put("{}")
			else
				local arrLen = (not mt) and plainArrayLength(v) or nil
				if arrLen then
					sb:put("[")
					for i = 1, arrLen do
						if i > 1 then
							sb:put(",")
						end
						encodeValueSB(v[i], sb, seen)
					end
					sb:put("]")
				else
					sb:put("{")
					local first = true
					for k, val in pairs(v) do
						if type(k) == "string" then
							if first then
								first = false
							else
								sb:put(",")
							end
							encodeStringSB(k, sb)
							sb:put(":")
							encodeValueSB(val, sb, seen)
						end
					end
					sb:put("}")
				end
			end
			seen[v] = nil
			return
		else
			error("json.encode: cannot encode a value of type " .. t)
		end
	end

	function json.encode(value)
		local sb
		local useSharedBuf = not encBufInUse
		if useSharedBuf then
			encBufInUse = true
			sb = sharedEncBuf
			sb:reset()
		else
			sb = stringBuffer.new(4096)
		end
		local seen
		local useSharedSeen = not seenInUse
		if useSharedSeen then
			seenInUse = true
			seen = sharedSeen
			t_clear(seen)
		else
			seen = {}
		end
		local ok, err = pcall(encodeValueSB, value, sb, seen)
		local out
		if ok then
			out = sb:get()
		else
			sb:reset()
		end
		if useSharedBuf then
			encBufInUse = false
		end
		if useSharedSeen then
			t_clear(seen)
			seenInUse = false
		end
		if not ok then
			error(err, 0)
		end
		return out
	end
else
	local function encodeStringToBuf(s, buf, n)
		local len = #s
		local i = 1
		while i <= len do
			local b = s_byte(s, i)
			if b < 32 or b == 34 or b == 92 then
				n = n + 1
				buf[n] = '"'
				local chunkStart = 1
				while i <= len do
					local c = s_byte(s, i)
					if c < 32 or c == 34 or c == 92 then
						if i > chunkStart then
							n = n + 1
							buf[n] = s_sub(s, chunkStart, i - 1)
						end
						n = n + 1
						buf[n] = escapesByByte[c]
						chunkStart = i + 1
					end
					i = i + 1
				end
				if chunkStart <= len then
					n = n + 1
					buf[n] = s_sub(s, chunkStart, len)
				end
				n = n + 1
				buf[n] = '"'
				return n
			end
			i = i + 1
		end
		buf[n + 1] = '"'
		buf[n + 2] = s
		buf[n + 3] = '"'
		return n + 3
	end

	local encodeValue
	encodeValue = function(v, buf, n, seen)
		if v == nil or v == json.null then
			n = n + 1
			buf[n] = "null"
			return n
		end
		local t = type(v)
		if t == "boolean" then
			n = n + 1
			buf[n] = v and "true" or "false"
			return n
		elseif t == "number" then
			n = n + 1
			if v ~= v or v == m_huge or v == -m_huge then
				buf[n] = "null"
			elseif v == m_floor(v) and m_abs(v) < 1e15 then
				buf[n] = s_format("%.0f", v == 0 and 0 or v)
			else
				buf[n] = s_format("%.17g", v)
			end
			return n
		elseif t == "string" then
			return encodeStringToBuf(v, buf, n)
		elseif t == "table" then
			if seen[v] then
				error("json.encode: cannot encode a table that contains itself")
			end
			seen[v] = true
			local mt = getmetatable(v)
			if mt == arrayMeta then
				local len = #v
				if len == 0 then
					n = n + 1
					buf[n] = "[]"
				else
					n = n + 1
					buf[n] = "["
					for i = 1, len do
						if i > 1 then
							n = n + 1
							buf[n] = ","
						end
						n = encodeValue(v[i], buf, n, seen)
					end
					n = n + 1
					buf[n] = "]"
				end
			elseif mt and mt.__jsonarray then
				local maxIdx = 0
				for k in pairs(v) do
					if type(k) == "number" and k > maxIdx then
						maxIdx = k
					end
				end
				if maxIdx == 0 then
					n = n + 1
					buf[n] = "[]"
				else
					n = n + 1
					buf[n] = "["
					for i = 1, maxIdx do
						if i > 1 then
							n = n + 1
							buf[n] = ","
						end
						n = encodeValue(v[i], buf, n, seen)
					end
					n = n + 1
					buf[n] = "]"
				end
			elseif next(v) == nil then
				n = n + 1
				buf[n] = "{}"
			else
				local arrLen = (not mt) and plainArrayLength(v) or nil
				if arrLen then
					n = n + 1
					buf[n] = "["
					for i = 1, arrLen do
						if i > 1 then
							n = n + 1
							buf[n] = ","
						end
						n = encodeValue(v[i], buf, n, seen)
					end
					n = n + 1
					buf[n] = "]"
				else
					n = n + 1
					buf[n] = "{"
					local first = true
					for k, val in pairs(v) do
						if type(k) == "string" then
							if first then
								first = false
							else
								n = n + 1
								buf[n] = ","
							end
							n = encodeStringToBuf(k, buf, n)
							n = n + 1
							buf[n] = ":"
							n = encodeValue(val, buf, n, seen)
						end
					end
					n = n + 1
					buf[n] = "}"
				end
			end
			seen[v] = nil
			return n
		else
			error("json.encode: cannot encode a value of type " .. t)
		end
	end

	function json.encode(value)
		local buf = {}
		encodeValue(value, buf, 0, {})
		return t_concat(buf)
	end
end

-- ===========================================================================
-- Decoder: JIT-friendly byte-level recursive-descent parser
-- ===========================================================================

local function decodeError(str, pos, msg)
	local line = 1
	for i = 1, pos - 1 do
		if s_byte(str, i) == 10 then -- '\n'
			line = line + 1
		end
	end
	error(s_format("json.decode: %s at position %d (line %d)", msg, pos, line))
end

local function skipWhitespace(str, pos)
	local b = s_byte(str, pos)
	while b == 32 or b == 9 or b == 10 or b == 13 do -- ' ', '\t', '\n', '\r'
		pos = pos + 1
		b = s_byte(str, pos)
	end
	return pos, b
end

local decodeValue

local unescapeByByte = {
	[34]  = '"',  -- '"'
	[92]  = "\\", -- '\\'
	[47]  = "/",  -- '/'
	[110] = "\n", -- 'n'
	[114] = "\r", -- 'r'
	[116] = "\t", -- 't'
	[98]  = "\b", -- 'b'
	[102] = "\f", -- 'f'
}

local function encodeUtf8(code)
	if code < 0x80 then
		return s_char(code)
	elseif code < 0x800 then
		return s_char(0xC0 + m_floor(code / 0x40), 0x80 + code % 0x40)
	elseif code < 0x10000 then
		return s_char(
			0xE0 + m_floor(code / 0x1000),
			0x80 + m_floor(code / 0x40) % 0x40,
			0x80 + code % 0x40
		)
	else
		return s_char(
			0xF0 + m_floor(code / 0x40000),
			0x80 + m_floor(code / 0x1000) % 0x40,
			0x80 + m_floor(code / 0x40) % 0x40,
			0x80 + code % 0x40
		)
	end
end

local sharedDecBuf = (hasSB and stringBuffer and stringBuffer.new) and stringBuffer.new(4096) or nil

local function decodeString(str, pos, len)
	-- pos points at the opening quote; scan raw bytes (100% JIT-compiled)
	local start = pos + 1
	local j = start
	local b
	while j <= len do
		b = s_byte(str, j)
		if b == 34 then -- '"' fast path: no escapes
			return s_sub(str, start, j - 1), j + 1
		elseif b == 92 then -- '\\'
			break
		end
		j = j + 1
	end
	if j > len then
		decodeError(str, pos, "unterminated string")
	end

	local sb = sharedDecBuf
	local out, n
	if sb then
		sb:reset()
	else
		out = {}
		n = 0
	end
	local i = start
	while true do
		if j > i then
			if sb then
				sb:put(s_sub(str, i, j - 1))
			else
				n = n + 1
				out[n] = s_sub(str, i, j - 1)
			end
		end
		if b == 34 then -- '"'
			if sb then
				return sb:get(), j + 1
			else
				return t_concat(out), j + 1
			end
		end
		-- b == 92 ('\\')
		local nb = s_byte(str, j + 1)
		if nb == 117 then -- 'u'
			local hex = s_sub(str, j + 2, j + 5)
			if not s_match(hex, "^%x%x%x%x$") then
				decodeError(str, j, "invalid \\u escape")
			end
			local code = tonumber(hex, 16)
			if code >= 0xD800 and code <= 0xDBFF then
				if s_byte(str, j + 6) == 92 and s_byte(str, j + 7) == 117 then
					local hex2 = s_sub(str, j + 8, j + 11)
					if not s_match(hex2, "^%x%x%x%x$") then
						decodeError(str, j + 6, "invalid \\u escape")
					end
					local low = tonumber(hex2, 16)
					if low >= 0xDC00 and low <= 0xDFFF then
						code = 0x10000 + (code - 0xD800) * 0x400 + (low - 0xDC00)
						local utf8ch = encodeUtf8(code)
						if sb then sb:put(utf8ch) else n = n + 1; out[n] = utf8ch end
						i = j + 12
					else
						decodeError(str, j, "invalid UTF-16 low surrogate")
					end
				else
					decodeError(str, j, "unpaired UTF-16 high surrogate")
				end
			elseif code >= 0xDC00 and code <= 0xDFFF then
				decodeError(str, j, "unpaired UTF-16 low surrogate")
			else
				local utf8ch = encodeUtf8(code)
				if sb then sb:put(utf8ch) else n = n + 1; out[n] = utf8ch end
				i = j + 6
			end
		else
			local rep = nb and unescapeByByte[nb]
			if not rep then
				decodeError(str, j, "invalid escape \\" .. (nb and s_char(nb) or "EOF"))
			end
			if sb then sb:put(rep) else n = n + 1; out[n] = rep end
			i = j + 2
		end
		j = i
		while j <= len do
			b = s_byte(str, j)
			if b == 34 or b == 92 then
				break
			end
			j = j + 1
		end
		if j > len then
			decodeError(str, pos, "unterminated string")
		end
	end
end

local function decodeNumber(str, pos)
	local start = pos
	local neg = false
	local b = s_byte(str, pos)
	if b == 45 then -- '-'
		neg = true
		pos = pos + 1
		b = s_byte(str, pos)
	end
	local intVal = 0
	local digits = 0
	if b == 48 then -- '0'
		digits = 1
		pos = pos + 1
		b = s_byte(str, pos)
		if b and b >= 48 and b <= 57 then
			decodeError(str, start, "invalid number (leading zero)")
		end
	elseif b and b >= 49 and b <= 57 then -- '1'..'9'
		intVal = b - 48
		digits = 1
		pos = pos + 1
		b = s_byte(str, pos)
		while b and b >= 48 and b <= 57 do
			intVal = intVal * 10 + (b - 48)
			digits = digits + 1
			pos = pos + 1
			b = s_byte(str, pos)
		end
	else
		decodeError(str, start, "invalid number")
	end
	-- Fast integer path: no '.', no 'e'/'E', <= 15 digits (exact IEEE-754 double, zero string alloc)
	if b ~= 46 and b ~= 101 and b ~= 69 and digits <= 15 then
		return neg and -intVal or intVal, pos
	end
	if b == 46 then -- '.'
		pos = pos + 1
		b = s_byte(str, pos)
		if not (b and b >= 48 and b <= 57) then
			decodeError(str, start, "invalid number (expected digit after '.')")
		end
		pos = pos + 1
		b = s_byte(str, pos)
		while b and b >= 48 and b <= 57 do
			pos = pos + 1
			b = s_byte(str, pos)
		end
	end
	if b == 101 or b == 69 then -- 'e' or 'E'
		pos = pos + 1
		b = s_byte(str, pos)
		if b == 43 or b == 45 then -- '+' or '-'
			pos = pos + 1
			b = s_byte(str, pos)
		end
		if not (b and b >= 48 and b <= 57) then
			decodeError(str, start, "invalid number (expected digit in exponent)")
		end
		pos = pos + 1
		b = s_byte(str, pos)
		while b and b >= 48 and b <= 57 do
			pos = pos + 1
			b = s_byte(str, pos)
		end
	end
	local num = tonumber(s_sub(str, start, pos - 1))
	if num == nil then
		decodeError(str, start, "invalid number")
	end
	return num, pos
end

local function decodeArray(str, pos, len)
	local result = setmetatable({}, arrayMeta)
	pos = pos + 1
	local b = s_byte(str, pos)
	if b == 32 or b == 9 or b == 10 or b == 13 then
		pos, b = skipWhitespace(str, pos + 1)
	end
	if b == 93 then -- ']'
		return result, pos + 1
	end
	local i = 1
	while true do
		local value
		value, pos = decodeValue(str, pos, len)
		result[i] = value
		i = i + 1
		b = s_byte(str, pos)
		if b == 32 or b == 9 or b == 10 or b == 13 then
			pos, b = skipWhitespace(str, pos + 1)
		end
		if b == 44 then -- ','
			pos = pos + 1
			b = s_byte(str, pos)
			if b == 32 or b == 9 or b == 10 or b == 13 then
				pos = skipWhitespace(str, pos + 1)
			end
		elseif b == 93 then -- ']'
			return result, pos + 1
		else
			decodeError(str, pos, "expected ',' or ']' in array")
		end
	end
end

local function decodeObject(str, pos, len)
	local result = {}
	pos = pos + 1
	local b = s_byte(str, pos)
	if b == 32 or b == 9 or b == 10 or b == 13 then
		pos, b = skipWhitespace(str, pos + 1)
	end
	if b == 125 then -- '}'
		return result, pos + 1
	end
	while true do
		if b ~= 34 then -- '"'
			decodeError(str, pos, "expected string key")
		end
		local key
		key, pos = decodeString(str, pos, len)
		b = s_byte(str, pos)
		if b == 32 or b == 9 or b == 10 or b == 13 then
			pos, b = skipWhitespace(str, pos + 1)
		end
		if b ~= 58 then -- ':'
			decodeError(str, pos, "expected ':' after key")
		end
		pos = pos + 1
		b = s_byte(str, pos)
		if b == 32 or b == 9 or b == 10 or b == 13 then
			pos = skipWhitespace(str, pos + 1)
		end
		local value
		value, pos = decodeValue(str, pos, len)
		result[key] = value
		b = s_byte(str, pos)
		if b == 32 or b == 9 or b == 10 or b == 13 then
			pos, b = skipWhitespace(str, pos + 1)
		end
		if b == 44 then -- ','
			pos = pos + 1
			b = s_byte(str, pos)
			if b == 32 or b == 9 or b == 10 or b == 13 then
				pos, b = skipWhitespace(str, pos + 1)
			end
		elseif b == 125 then -- '}'
			return result, pos + 1
		else
			decodeError(str, pos, "expected ',' or '}' in object")
		end
	end
end

decodeValue = function(str, pos, len)
	local b = s_byte(str, pos)
	if b == 32 or b == 9 or b == 10 or b == 13 then
		pos, b = skipWhitespace(str, pos + 1)
	end
	if b == 34 then -- '"'
		return decodeString(str, pos, len)
	elseif b == 123 then -- '{'
		return decodeObject(str, pos, len)
	elseif b == 91 then -- '['
		return decodeArray(str, pos, len)
	elseif b == 116 -- 't'
		and s_byte(str, pos + 1) == 114 -- 'r'
		and s_byte(str, pos + 2) == 117 -- 'u'
		and s_byte(str, pos + 3) == 101 -- 'e'
	then
		return true, pos + 4
	elseif b == 102 -- 'f'
		and s_byte(str, pos + 1) == 97  -- 'a'
		and s_byte(str, pos + 2) == 108 -- 'l'
		and s_byte(str, pos + 3) == 115 -- 's'
		and s_byte(str, pos + 4) == 101 -- 'e'
	then
		return false, pos + 5
	elseif b == 110 -- 'n'
		and s_byte(str, pos + 1) == 117 -- 'u'
		and s_byte(str, pos + 2) == 108 -- 'l'
		and s_byte(str, pos + 3) == 108 -- 'l'
	then
		return json.null, pos + 4
	elseif b == 45 or (b and b >= 48 and b <= 57) then -- '-' or '0'..'9'
		return decodeNumber(str, pos)
	else
		decodeError(str, pos, "unexpected character '" .. (b and s_char(b) or "EOF") .. "'")
	end
end

function json.decode(str)
	if str == nil or str == "" then
		return nil
	end
	local len = #str
	local pos = skipWhitespace(str, 1)
	if pos > len then
		return nil
	end
	local value, nextPos = decodeValue(str, pos, len)
	nextPos = skipWhitespace(str, nextPos)
	if nextPos <= len then
		decodeError(str, nextPos, "unexpected trailing data")
	end
	return value
end

return json
