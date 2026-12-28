using System;
using System.Security.Cryptography;

namespace DeskLab {
    // Relay-only crypto helpers. The Windows client keeps its DPAPI-backed
    // identity implementation in src/Identity.cs.
    internal static class KeyMaterial {
        public static byte[] Random(int n) {
            var b = new byte[n];
            using (var gen = RandomNumberGenerator.Create()) gen.GetBytes(b);
            return b;
        }

        public static string Hex(byte[] b) {
            using (var hash = SHA256.Create())
                return BitConverter.ToString(hash.ComputeHash(b)).Replace("-", "");
        }

        public static string Identity(string digest) {
            return (Convert.ToUInt64(digest.Substring(0, 14), 16) % 900000000UL + 100000000UL).ToString();
        }
    }
}
