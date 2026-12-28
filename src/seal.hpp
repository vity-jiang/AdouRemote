#pragma once
#include <bcrypt.h>
#pragma comment(lib,"bcrypt.lib")

// CNG holds the expanded key. Each direction has a new 256-bit key for each
// approved session. The 96-bit IV is an increasing counter, never a record ID.
struct PacketKey {
    BCRYPT_ALG_HANDLE provider=nullptr;
    BCRYPT_KEY_HANDLE key=nullptr;
    ~PacketKey(){
        if(key)BCryptDestroyKey(key);
        if(provider)BCryptCloseAlgorithmProvider(provider,0);
    }
};
EXPOSE PacketKey* OpenPacketKey(unsigned char* material,int length) noexcept {
    if(!material||length!=32)return nullptr;
    std::unique_ptr<PacketKey> slot(new(std::nothrow) PacketKey{});
    if(!slot||BCryptOpenAlgorithmProvider(&slot->provider,BCRYPT_AES_ALGORITHM,nullptr,0)<0)return nullptr;
    WCHAR mode[]=BCRYPT_CHAIN_MODE_GCM;
    if(BCryptSetProperty(slot->provider,BCRYPT_CHAINING_MODE,reinterpret_cast<PUCHAR>(mode),sizeof(mode),0)<0)return nullptr;
    if(BCryptGenerateSymmetricKey(slot->provider,&slot->key,nullptr,0,material,32,0)<0)return nullptr;
    return slot.release();
}
EXPOSE void ClosePacketKey(PacketKey* p) noexcept {delete p;}
EXPOSE int CryptPacket(PacketKey* slot,PUCHAR bytes,int length,int seal) noexcept {
    if(!slot||!bytes||length<29||length>1200)return 0;
    BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO params;
    BCRYPT_INIT_AUTH_MODE_INFO(params);
    params.pbNonce=bytes;params.cbNonce=12;
    params.pbTag=bytes+length-16;params.cbTag=16;
    ULONG count=0,n=ULONG(length-28);
    auto payload=bytes+12;
    auto status=seal?BCryptEncrypt(slot->key,payload,n,&params,nullptr,0,payload,n,&count,0):
                     BCryptDecrypt(slot->key,payload,n,&params,nullptr,0,payload,n,&count,0);
    return status>=0&&count==n;
}
