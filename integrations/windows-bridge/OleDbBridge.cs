using System;
using System.Collections.Generic;
using System.Data;
using System.Data.OleDb;
using System.Globalization;
using System.IO;
using System.Text;
using System.Text.RegularExpressions;
using System.Web.Script.Serialization;

// .NET Framework bridge for Microsoft OLE DB Driver 19 for SQL Server.
// Keep the transport private: this executable never accepts SQL, credentials,
// provider names, or connection strings from callers.
internal static class OleDbBridge
{
    private const int MaxRows = 1024;
    private const int MaxColumns = 128;
    private const int MaxCellBytes = 64 * 1024;
    private const int MaxTextBytes = 16 * 1024 * 1024;
    private const int MaxResponseBytes = 32 * 1024 * 1024;
    private const int MaxRequestBytes = 128 * 1024;
    private static readonly Encoding Utf8 = new UTF8Encoding(false, true);
    private const string Identifier = @"[A-Za-z_][A-Za-z0-9_]{0,127}";

    public sealed class Request
    {
        public string server { get; set; }
        public string catalog { get; set; }
        public string relation { get; set; }
        public string key_column { get; set; }
        public string key { get; set; }
        public string[] columns { get; set; }
    }

    private sealed class ResultRow
    {
        public object[] values { get; set; }
        public string issue { get; set; }
    }

    public static int Main(string[] args)
    {
        var json = new JavaScriptSerializer { MaxJsonLength = MaxResponseBytes, RecursionLimit = 16 };
        try
        {
            if (args.Length != 0)
                throw new InvalidDataException("the OLE DB bridge accepts only the private stdin request");
            var buffer = new char[MaxRequestBytes + 1];
            int count;
            using (var input = new StreamReader(Console.OpenStandardInput(), Utf8, false))
                count = input.ReadBlock(buffer, 0, buffer.Length);
            if (count == buffer.Length || Utf8.GetByteCount(buffer, 0, count) > MaxRequestBytes)
                throw new InvalidDataException("OLE DB bridge request exceeded 128 KiB");

            Request request;
            try
            {
                request = json.Deserialize<Request>(new string(buffer, 0, count));
            }
            catch (ArgumentException)
            {
                throw new InvalidDataException("invalid OLE DB bridge request");
            }
            Validate(request);
            if (Environment.OSVersion.Platform != PlatformID.Win32NT || Type.GetType("Mono.Runtime") != null)
                throw new InvalidDataException("the SQL Server OLE DB bridge requires Windows .NET Framework");

            var serialized = Utf8.GetBytes(json.Serialize(Read(request)));
            if (serialized.Length > MaxResponseBytes)
                throw new InvalidDataException("OLE DB bridge response exceeded 32 MiB");
            using (Stream output = Console.OpenStandardOutput())
                output.Write(serialized, 0, serialized.Length);
            return 0;
        }
        catch (InvalidDataException error)
        {
            Console.Error.WriteLine(error.Message);
            return 1;
        }
        catch (Exception error)
        {
            // Provider messages can contain secrets or server-side data.
            Console.Error.WriteLine("OLE DB bridge failed ({0}, HRESULT 0x{1:X8})",
                error.GetType().Name, error.HResult);
            return 1;
        }
    }

    private static void Validate(Request request)
    {
        if (request == null
            || !Matches(request.relation, @"\A" + Identifier + @"(?:\." + Identifier + @")?\z")
            || !Matches(request.key_column, @"\A" + Identifier + @"\z"))
            throw new InvalidDataException("expected an unquoted [schema.]view and key column");
        if (!Matches(request.server, @"\Atcp:[A-Za-z0-9][A-Za-z0-9.\-]{0,252}(?:,[0-9]{1,5})?\z")
            || !Matches(request.catalog, @"\A" + Identifier + @"\z"))
            throw new InvalidDataException("expected tcp:host[,port] and a SQL Server database identifier");
        if (String.IsNullOrEmpty(request.key) || request.key.Trim() != request.key
            || Utf8.GetByteCount(request.key) > 256 || Array.Exists(request.key.ToCharArray(), Char.IsControl))
            throw new InvalidDataException("expected a nonempty text lookup key of at most 256 bytes");
        if (request.columns == null || request.columns.Length > MaxColumns
            || !Array.Exists(request.columns, column => String.Equals(column, request.key_column, StringComparison.Ordinal)))
            throw new InvalidDataException("expected up to 128 result columns including the lookup key");
    }

    private static bool Matches(string value, string pattern)
    {
        return value != null && Regex.IsMatch(value, pattern, RegexOptions.CultureInvariant);
    }

    private static object Read(Request request)
    {
        var settings = new OleDbConnectionStringBuilder {
            Provider = "MSOLEDBSQL19",
            DataSource = request.server,
            PersistSecurityInfo = false
        };
        settings["Initial Catalog"] = request.catalog;
        settings["Integrated Security"] = "SSPI";
        settings["Use Encryption for Data"] = "Mandatory";
        settings["Trust Server Certificate"] = false;
        settings["Application Intent"] = "ReadOnly";
        settings["Mode"] = "Read";
        settings["Connect Timeout"] = 5;

        using (var connection = new OleDbConnection(settings.ConnectionString))
        {
            connection.Open();
            using (var transaction = connection.BeginTransaction(IsolationLevel.ReadCommitted))
            {
                CheckPrincipal(connection, transaction, request.relation);
                string projection = ReadProjection(connection, transaction, request);
                object result;
                using (var command = connection.CreateCommand())
                {
                    command.Transaction = transaction;
                    command.CommandTimeout = 15;
                    command.CommandText = "SELECT " + projection + " FROM " + request.relation
                        + " WHERE " + request.key_column + " = ?";
                    command.Parameters.Add("lookup", OleDbType.VarWChar, 256).Value = request.key;
                    using (OleDbDataReader reader = command.ExecuteReader(CommandBehavior.SingleResult))
                        result = ReadResult(reader);
                }
                transaction.Rollback();
                return result;
            }
        }
    }

    private static void CheckPrincipal(OleDbConnection connection, OleDbTransaction transaction, string relation)
    {
        // Application intent is a routing hint. Refuse privileged principals
        // and require SELECT-only permissions on the selected database view.
        using (var command = connection.CreateCommand())
        {
            command.Transaction = transaction;
            command.CommandTimeout = 15;
            command.CommandText = "SELECT CASE WHEN IS_SRVROLEMEMBER('sysadmin') = 0"
                + " AND IS_MEMBER('db_owner') = 0 AND IS_MEMBER('db_datawriter') = 0"
                + " AND OBJECTPROPERTYEX(OBJECT_ID(?), 'IsView') = 1"
                + " AND HAS_PERMS_BY_NAME(?, 'OBJECT', 'SELECT') = 1"
                + " AND HAS_PERMS_BY_NAME(?, 'OBJECT', 'INSERT') = 0"
                + " AND HAS_PERMS_BY_NAME(?, 'OBJECT', 'UPDATE') = 0"
                + " AND HAS_PERMS_BY_NAME(?, 'OBJECT', 'DELETE') = 0"
                + " AND NOT EXISTS (SELECT 1 FROM sys.columns"
                + " WHERE object_id = OBJECT_ID(?)"
                + " AND HAS_PERMS_BY_NAME(?, 'OBJECT', 'UPDATE', name, 'COLUMN') = 1)"
                + " THEN 1 ELSE 0 END";
            for (int index = 0; index < 7; index++)
                command.Parameters.Add("relation" + index, OleDbType.VarWChar, 257).Value = relation;
            if (!Object.Equals(command.ExecuteScalar(), 1))
                throw new InvalidDataException("OLE DB requires a non-privileged SELECT-only login and a readable view");
        }
    }

    private static string ReadProjection(OleDbConnection connection, OleDbTransaction transaction, Request request)
    {
        var used = new HashSet<string>(request.columns, StringComparer.Ordinal);
        var projection = new List<string>();
        using (var command = connection.CreateCommand())
        {
            command.Transaction = transaction;
            command.CommandTimeout = 15;
            command.CommandText = "SELECT c.name, t.name FROM sys.columns AS c"
                + " LEFT JOIN sys.types AS t ON t.user_type_id = c.system_type_id"
                + " WHERE c.object_id = OBJECT_ID(?) ORDER BY c.column_id";
            command.Parameters.Add("relation", OleDbType.VarWChar, 257).Value = request.relation;
            using (OleDbDataReader reader = command.ExecuteReader(CommandBehavior.SingleResult))
            {
                while (reader.Read())
                {
                    if (projection.Count == MaxColumns)
                        throw new InvalidDataException("OLE DB result exceeded 128 columns");
                    string name = reader.GetString(0);
                    string quoted = "[" + name.Replace("]", "]]") + "]";
                    string value = "CAST(NULL AS int)";
                    if (used.Contains(name) && !reader.IsDBNull(1))
                    {
                        switch (reader.GetString(1))
                        {
                            case "char":
                            case "varchar":
                            case "text":
                            case "nchar":
                            case "nvarchar":
                            case "ntext":
                                // OleDbDataReader.GetChars materializes the full
                                // value even in sequential mode. Bound it on the server.
                                string text = "CONVERT(nvarchar(max), " + quoted + ")";
                                value = "CASE WHEN DATALENGTH(" + text + ") <= "
                                    + (MaxCellBytes * 2).ToString(CultureInfo.InvariantCulture) + " THEN " + text + " END";
                                break;
                            case "tinyint":
                            case "smallint":
                            case "int":
                            case "bigint":
                            case "decimal":
                            case "numeric":
                            case "money":
                            case "smallmoney":
                            case "real":
                            case "float":
                            case "bit":
                            case "date":
                                value = quoted;
                                break;
                        }
                    }
                    projection.Add(value + " AS " + quoted);
                }
            }
        }
        if (projection.Count == 0)
            throw new InvalidDataException("OLE DB view has no visible columns");
        return String.Join(", ", projection);
    }

    private static object ReadResult(OleDbDataReader reader)
    {
        int width = reader.FieldCount;
        if (width == 0 || width > MaxColumns)
            throw new InvalidDataException("OLE DB result must contain 1 to 128 columns");
        var columns = new string[width];
        var types = new OleDbType[width];
        using (DataTable schema = reader.GetSchemaTable())
        {
            if (schema == null || schema.Rows.Count != width)
                throw new InvalidDataException("OLE DB did not report complete result metadata");
            foreach (DataRow column in schema.Rows)
            {
                int ordinal = (int)column["ColumnOrdinal"];
                if (ordinal < 0 || ordinal >= width || columns[ordinal] != null)
                    throw new InvalidDataException("OLE DB supplied invalid result column ordinals");
                columns[ordinal] = reader.GetName(ordinal);
                types[ordinal] = (OleDbType)(int)column["ProviderType"];
            }
        }

        int snapshotBytes = 0;
        var rows = new List<ResultRow>();
        while (reader.Read())
        {
            if (rows.Count == MaxRows)
                throw new InvalidDataException("lookup exceeded 1024 rows");
            var row = new ResultRow { values = new object[width] };
            for (int index = 0; index < width; index++)
            {
                if (reader.IsDBNull(index))
                    continue;
                try
                {
                    row.values[index] = ReadValue(reader.GetValue(index), types[index], ref snapshotBytes);
                }
                catch (FormatException)
                {
                    if (row.issue == null)
                        row.issue = "OLE DB result column " + (index + 1) + " has an unsupported or invalid value";
                }
            }
            rows.Add(row);
        }
        return new { columns, rows };
    }

    private static object ReadValue(object value, OleDbType type, ref int snapshotBytes)
    {
        if (value is string)
            return Text((string)value, ref snapshotBytes);
        if (value is DateTime && type == OleDbType.DBDate)
            return Text(((DateTime)value).ToString("yyyy-MM-dd", CultureInfo.InvariantCulture), ref snapshotBytes);
        if (value is bool)
            return new { boolean = (bool)value };
        if (value is byte || value is sbyte || value is short || value is ushort
            || value is int || value is uint || value is long)
            return new { integer = Convert.ToInt64(value, CultureInfo.InvariantCulture) };
        if (value is float || value is double || value is decimal)
        {
            var number = Convert.ToDouble(value, CultureInfo.InvariantCulture);
            if (Double.IsNaN(number) || Double.IsInfinity(number))
                throw new FormatException();
            return new Dictionary<string, double> { { "decimal", number } };
        }
        throw new FormatException();
    }

    private static object Text(string text, ref int snapshotBytes)
    {
        int count;
        try
        {
            count = Utf8.GetByteCount(text);
        }
        catch (EncoderFallbackException error)
        {
            throw new FormatException("invalid UTF-16 text", error);
        }
        if (count > MaxCellBytes)
            throw new FormatException();
        snapshotBytes += count;
        if (snapshotBytes > MaxTextBytes)
            throw new InvalidDataException("lookup exceeded 16 MiB of text");
        return new { text };
    }
}
