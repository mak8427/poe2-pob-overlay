-- Minimal, self-contained JSON encode/decode for the pob-mcp bridge.
-- Only handles what the bridge protocol needs: objects, arrays, strings,
-- numbers, booleans, and null. No external dependencies (LuaJIT 5.1 safe).

local s_byte = string.byte
local s_sub = string.sub
local s_find = string.find
local s_gsub = string.gsub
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
local tostring = tostring
local getmetatable = getmetatable
local setmetatable = setmetatable
local error = error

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
-- Single pairs() scan: if every key is a positive integer and count == maxIdx,
-- keys are guaranteed to be 1..count with no holes.
local function plainArrayLength(t)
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

local escapes = {
	['"'] = '\\"', ["\\"] = "\\\\", ["\n"] = "\\n", ["\r"] = "\\r",
	["\t"] = "\\t", ["\b"] = "\\b", ["\f"] = "\\f",
}

local function escapeChar(c)
	local esc = escapes[c]
	if esc then
		return esc
	end
	return s_format("\\u%04x", s_byte(c))
end

local function encodeStringToBuf(s, buf, n)
	buf[n + 1] = '"'
	if not s_find(s, '[%z\1-\31\\"]') then
		buf[n + 2] = s
	else
		buf[n + 2] = s_gsub(s, '[%z\1-\31\\"]', escapeChar)
	end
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
			buf[n] = "null" -- NaN/Inf aren't valid JSON; avoid emitting a broken frame
		elseif v == m_floor(v) and m_abs(v) < 1e15 then
			buf[n] = s_format("%d", v)
		else
			buf[n] = s_format("%.17g", v)
		end
		return n
	elseif t == "string" then
		return encodeStringToBuf(v, buf, n)
	elseif t == "table" then
		if not seen then
			seen = {}
		end
		if seen[v] then
			error("json.encode: cannot encode a table that contains itself")
		end
		seen[v] = true
		local mt = getmetatable(v)
		if mt == arrayMeta then
			-- Fast path for json.array() tables: use #v directly without pairs() scan.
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
	encodeValue(value, buf, 0, nil)
	return t_concat(buf)
end

-- Decoder: a fast byte-level recursive-descent parser.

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
	while true do
		local b = s_byte(str, pos)
		if b == 32 or b == 9 or b == 10 or b == 13 then -- ' ', '\t', '\n', '\r'
			pos = pos + 1
		else
			return pos
		end
	end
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

local function decodeString(str, pos)
	-- pos points at the opening quote
	local start = pos + 1
	local firstSpecial = s_find(str, '["\\]', start)
	if not firstSpecial then
		decodeError(str, pos, "unterminated string")
	end
	if s_byte(str, firstSpecial) == 34 then -- '"' fast path: no escapes
		return s_sub(str, start, firstSpecial - 1), firstSpecial + 1
	end

	local out = {}
	local n = 0
	local i = start
	local j = firstSpecial
	while true do
		if j > i then
			n = n + 1
			out[n] = s_sub(str, i, j - 1)
		end
		local b = s_byte(str, j)
		if b == 34 then -- '"'
			return t_concat(out), j + 1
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
				-- UTF-16 high surrogate: must be followed by \uDC00..\uDFFF low surrogate
				if s_byte(str, j + 6) == 92 and s_byte(str, j + 7) == 117 then
					local hex2 = s_sub(str, j + 8, j + 11)
					if not s_match(hex2, "^%x%x%x%x$") then
						decodeError(str, j + 6, "invalid \\u escape")
					end
					local low = tonumber(hex2, 16)
					if low >= 0xDC00 and low <= 0xDFFF then
						code = 0x10000 + (code - 0xD800) * 0x400 + (low - 0xDC00)
						n = n + 1
						out[n] = encodeUtf8(code)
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
				n = n + 1
				out[n] = encodeUtf8(code)
				i = j + 6
			end
		else
			local rep = nb and unescapeByByte[nb]
			if not rep then
				decodeError(str, j, "invalid escape \\" .. (nb and s_char(nb) or "EOF"))
			end
			n = n + 1
			out[n] = rep
			i = j + 2
		end
		j = s_find(str, '["\\]', i)
		if not j then
			decodeError(str, pos, "unterminated string")
		end
	end
end

local function decodeNumber(str, pos)
	local start = pos
	local b = s_byte(str, pos)
	if b == 45 then -- '-'
		pos = pos + 1
		b = s_byte(str, pos)
	end
	if b == 48 then -- '0'
		pos = pos + 1
		b = s_byte(str, pos)
		if b and b >= 48 and b <= 57 then
			decodeError(str, start, "invalid number (leading zero)")
		end
	elseif b and b >= 49 and b <= 57 then -- '1'..'9'
		pos = pos + 1
		b = s_byte(str, pos)
		while b and b >= 48 and b <= 57 do
			pos = pos + 1
			b = s_byte(str, pos)
		end
	else
		decodeError(str, start, "invalid number")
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

local function decodeArray(str, pos)
	local result = json.array({})
	pos = skipWhitespace(str, pos + 1)
	if s_byte(str, pos) == 93 then -- ']'
		return result, pos + 1
	end
	local i = 1
	while true do
		local value
		value, pos = decodeValue(str, pos)
		result[i] = value
		i = i + 1
		pos = skipWhitespace(str, pos)
		local b = s_byte(str, pos)
		if b == 44 then -- ','
			pos = skipWhitespace(str, pos + 1)
		elseif b == 93 then -- ']'
			return result, pos + 1
		else
			decodeError(str, pos, "expected ',' or ']' in array")
		end
	end
end

local function decodeObject(str, pos)
	local result = {}
	pos = skipWhitespace(str, pos + 1)
	if s_byte(str, pos) == 125 then -- '}'
		return result, pos + 1
	end
	while true do
		if s_byte(str, pos) ~= 34 then -- '"'
			decodeError(str, pos, "expected string key")
		end
		local key
		key, pos = decodeString(str, pos)
		pos = skipWhitespace(str, pos)
		if s_byte(str, pos) ~= 58 then -- ':'
			decodeError(str, pos, "expected ':' after key")
		end
		pos = skipWhitespace(str, pos + 1)
		local value
		value, pos = decodeValue(str, pos)
		result[key] = value
		pos = skipWhitespace(str, pos)
		local b = s_byte(str, pos)
		if b == 44 then -- ','
			pos = skipWhitespace(str, pos + 1)
		elseif b == 125 then -- '}'
			return result, pos + 1
		else
			decodeError(str, pos, "expected ',' or '}' in object")
		end
	end
end

decodeValue = function(str, pos)
	pos = skipWhitespace(str, pos)
	local b = s_byte(str, pos)
	if b == 34 then -- '"'
		return decodeString(str, pos)
	elseif b == 123 then -- '{'
		return decodeObject(str, pos)
	elseif b == 91 then -- '['
		return decodeArray(str, pos)
	elseif b == 116 and s_sub(str, pos, pos + 3) == "true" then -- 't'
		return true, pos + 4
	elseif b == 102 and s_sub(str, pos, pos + 4) == "false" then -- 'f'
		return false, pos + 5
	elseif b == 110 and s_sub(str, pos, pos + 3) == "null" then -- 'n'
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
	local pos = skipWhitespace(str, 1)
	if pos > #str then
		return nil
	end
	local value, nextPos = decodeValue(str, pos)
	nextPos = skipWhitespace(str, nextPos)
	if nextPos <= #str then
		decodeError(str, nextPos, "unexpected trailing data")
	end
	return value
end

return json
